//! 将不同来源收敛为通知，只交付展示字段、稳定 ID 和经校验的站内目标。
use super::{Lua, valid_id};
use serde_json::Value;
use std::ffi::{CStr, c_int};

// 正文与引用共用每条记录的字数上限，限制存档大小。
const BODY: usize = 950;
const QUOTE: usize = 180;

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_rawseti(l: Lua, index: c_int, n: c_int);
}

// B 站消息序列号和 UID 可能超过 LuaJIT 双精度整数范围，始终按十进制串传递。
pub(super) fn id(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if valid_id(s) => Some(s.clone()),
        _ => v.as_u64().map(|n| n.to_string()),
    }
}

fn field(lua: Lua, key: &CStr, value: &str) {
    lua.push_bytes(value.as_bytes());
    lua.set(key);
}

// 记录按行保存，控制字符不能进入字段或伪造下一条记录。
fn clean(s: &str, limit: usize) -> String {
    let mut out = String::new();
    for (i, c) in s.trim().chars().enumerate() {
        if i == limit {
            out.push('…');
            break;
        }
        out.push(if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
            ' '
        } else {
            c
        });
    }
    out
}

fn text<'a>(fields: &[&'a Value]) -> &'a str {
    fields
        .iter()
        .find_map(|v| v.as_str().filter(|s| !s.trim().is_empty()))
        .unwrap_or("")
}

fn avatar(lua: Lua, face: &str) {
    if !face.is_empty() && face.len() <= 512 && !face.contains(char::is_control) {
        field(lua, c"face", face);
    }
}

pub(super) fn profile(lua: Lua, user: &Value) {
    avatar(lua, text(&[&user["avatar"], &user["face"]]));
    // 导航、名片与消息的会员字段不同。仅凭会员类型不能判断是否仍在有效期内。
    let vip = &user["vip"];
    let number = |values: &[&Value]| values.iter().find_map(|v| v.as_u64());
    let status = number(&[&vip["status"], &user["vipStatus"], &user["vip_status"]]);
    let kind = number(&[&vip["type"], &user["vipType"], &user["vip_type"]]);
    if let Some(active) = status
        .map(|s| s == 1 && kind != Some(0))
        .or_else(|| vip.as_bool())
    {
        lua.push_integer(active as isize);
        lua.set(c"vip");
    }
}

fn sender(lua: Lua, user: &Value) {
    if let Some(mid) = id(&user["mid"]).filter(|mid| mid != "0") {
        field(lua, c"mid", &mid);
    }
    profile(lua, user);
}

fn dm_body(msg: &Value) -> String {
    let data = &msg["content"];
    let parsed;
    let data = if let Some(raw) = data.as_str() {
        parsed = serde_json::from_str(raw).unwrap_or(Value::Null);
        &parsed
    } else {
        data
    };
    match msg["msg_type"].as_u64() {
        Some(2) => "[图片]".into(),
        _ => {
            let body = text(&[
                &data["content"],
                &data["text"],
                &data["title"],
                &data["name"],
                data,
            ]);
            if body.is_empty() {
                "[非文字消息]".into()
            } else {
                clean(body, BODY)
            }
        }
    }
}

fn message(lua: Lua, source: &str, v: &Value) -> Option<()> {
    let item = &v["item"];
    let (key, author, body, quote, time) = match source {
        "whisper" => {
            if v["session_type"] != 1
                || v["is_dnd"] == 1
                || (v["is_intercept"] == 1 && v["is_trust"] != 1)
            {
                return None;
            }
            let mid = id(&v["talker_id"])?;
            let seq = id(&v["max_seqno"]).or_else(|| id(&v["last_msg"]["msg_seqno"]))?;
            field(lua, c"mid", &mid);
            field(lua, c"seq", &seq);
            // 类型 0 是普通用户。系统会话即使资料暂缺，也不能把对端 ID 当作普通 UID 查名片。
            let account = &v["account_info"];
            if v["system_msg_type"]
                .as_u64()
                .map_or(account.is_object(), |kind| kind != 0)
            {
                lua.table(2);
                let name = clean(text(&[&account["name"]]), 50);
                if !name.is_empty() {
                    field(lua, c"author", &name);
                }
                avatar(lua, text(&[&account["pic_url"]]));
                lua.set(c"account");
            }
            if let Some(url) = super::links::target(source, v) {
                field(lua, c"target", &url);
            }
            lua.push_integer(v["last_msg"]["timestamp"].as_u64().unwrap_or(0) as isize);
            lua.set(c"time");
            lua.push_integer(v["unread_count"].as_u64().unwrap_or(0).min(100) as isize);
            lua.set(c"unread");
            return Some(());
        }
        "messages" => {
            // 私信记录还可能包含己方消息、撤回内容和系统提示。调用方另按会话对端过滤。
            if v["msg_status"].as_u64().unwrap_or(0) != 0 || v["msg_type"] == 5 {
                return None;
            }
            let mid = id(&v["sender_uid"])?;
            let seq = id(&v["msg_seqno"])?;
            field(lua, c"mid", &mid);
            field(lua, c"seq", &seq);
            (
                format!("{mid}:{seq}"),
                format!("UID {mid}"),
                dm_body(v),
                "",
                &v["timestamp"],
            )
        }
        "sys_msg" => (
            id(&v["id"]).or_else(|| id(&v["cursor"]))?,
            clean(text(&[&v["title"]]), 80),
            clean(text(&[&v["content"]]), BODY),
            "",
            &v["time_at"],
        ),
        "like" => {
            let time = &v["like_time"];
            let users = v["users"].as_array().map(Vec::as_slice).unwrap_or_default();
            // 人数按整条通知计算，只把前三位交给插件加载头像和补查名片。
            let people = v["counts"].as_u64().unwrap_or(users.len() as u64);
            let mut users = users.iter().filter(|u| u.is_object()).peekable();
            let author = if let Some(first) = users.peek() {
                let name = clean(text(&[&first["nickname"]]), 50);
                lua.table(0);
                for (i, user) in users.take(3).enumerate() {
                    lua.table(3);
                    sender(lua, user);
                    // SAFETY: 栈顶为点赞者资料，-2 是上面创建的数组，索引在 1..=3。
                    unsafe { lua_rawseti(lua, -2, i as c_int + 1) }
                }
                lua.set(c"likers");
                name
            } else {
                String::new()
            };
            let author = if author.is_empty() && people > 1 {
                format!("{people} 人")
            } else if people > 1 {
                format!("{author}等 {people} 人")
            } else {
                author
            };
            let content = text(&[
                &item["target_reply_content"],
                &item["title"],
                &item["business"],
            ]);
            // 同一作品的点赞会复用通知 ID，只有本次点赞时间也相同才是重复记录。
            (
                format!("{}:{}", id(&v["id"])?, id(time)?),
                author,
                clean(content, BODY),
                "",
                time,
            )
        }
        "reply" | "at" => {
            let user = &v["user"];
            sender(lua, user);
            let time = &v[if source == "reply" {
                "reply_time"
            } else {
                "at_time"
            }];
            let key = format!(
                "{}:{}",
                id(&v["id"])?,
                id(&item["source_id"])
                    .or_else(|| id(time))
                    .unwrap_or_default()
            );
            let author = clean(text(&[&user["nickname"]]), 50);
            let content = text(&[&item["source_content"], &item["desc"], &item["title"]]);
            let quote = text(&[
                &item["target_reply_content"],
                &item["root_reply_content"],
                &item["title"],
            ]);
            let quote = if quote == content { "" } else { quote };
            let limit = if quote.is_empty() { BODY } else { BODY - QUOTE };
            (key, author, clean(content, limit), quote, time)
        }
        _ => return None,
    };
    if source != "messages"
        && let Some(url) = super::links::target(source, v)
    {
        field(lua, c"target", &url);
    }
    field(lua, c"id", &key);
    field(
        lua,
        c"author",
        if author.is_empty() {
            "哔哩哔哩"
        } else {
            &author
        },
    );
    field(
        lua,
        c"text",
        if body.is_empty() {
            "[非文字消息]"
        } else {
            &body
        },
    );
    field(lua, c"quote", &clean(quote, QUOTE));
    field(
        lua,
        c"time",
        &id(time).unwrap_or_else(|| clean(text(&[time]), 32)),
    );
    Some(())
}

pub(super) fn decode(lua: Lua, source: &str, data: &Value) -> c_int {
    lua.table(0);
    let mut index = 0;
    let mut push = |v: &Value, uid: Option<&str>| {
        if index >= 200 {
            return;
        }
        lua.table(6);
        if source == "cards" {
            let mid = id(&v["mid"]).or_else(|| uid.filter(|s| valid_id(s)).map(str::to_owned));
            let name = clean(text(&[&v["name"], &v["uname"]]), 50);
            if let Some(mid) = mid {
                field(lua, c"mid", &mid);
                if !name.is_empty() {
                    field(lua, c"author", &name);
                }
                profile(lua, v);
            } else {
                lua.pop();
                return;
            }
        } else if message(lua, source, v).is_none() {
            lua.pop();
            return;
        }
        index += 1;
        // SAFETY: 栈顶为本轮新表，-2 是此前创建的数组，索引在 1..=200。
        unsafe { lua_rawseti(lua, -2, index) }
    };
    let list = match source {
        "at" | "reply" => data.get("items"),
        "like" => {
            if let Some(latest) = data["latest"]["items"].as_array()
                && data["total"].get("items").is_some()
            {
                for v in latest {
                    push(v, None);
                }
            }
            data["total"]
                .get("items")
                .or_else(|| data["latest"].get("items"))
        }
        "sys_msg" => data.get("system_notify_list"),
        "whisper" => data.get("session_list"),
        "messages" => data.get("messages"),
        "cards" => Some(data),
        _ => None,
    };
    match list {
        Some(Value::Array(rows)) => {
            for v in rows {
                push(v, None)
            }
        }
        Some(Value::Object(rows)) if source == "cards" => {
            for (k, v) in rows {
                push(v, Some(k))
            }
        }
        Some(Value::Null) => (),
        _ => return lua.failure("invalid message list"),
    }
    lua.set(c"items");
    // 过滤己方或撤回内容前的最高序号，避免列表先更新、正文尚未可见时跳过消息。
    if source == "messages"
        && let Some(max_seq) = data["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| id(&v["msg_seqno"]))
            .max_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)))
    {
        field(lua, c"last", &max_seq);
    }
    1
}
