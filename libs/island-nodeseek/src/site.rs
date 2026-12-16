//! 只生成固定的站内目标，返回给 Lua 的信息限于展示字段和去重所需的编号。
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use roxmltree::{Document, ParsingOptions};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

const ORIGIN: &str = "https://www.nodeseek.com";
const INVALID: &str = "invalid";
pub(crate) const LIMIT: usize = 1024 * 1024;
const MAX_ITEMS: usize = 100;

fn number(s: &str) -> Option<u64> {
    if s.is_empty() || s.len() > 20 || !s.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn id(v: &Value) -> Option<String> {
    v.as_u64()
        .or_else(|| number(v.as_str()?))
        .filter(|n| *n > 0)
        .map(|n| n.to_string())
}

fn text(v: &Value) -> Option<&str> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn integer(v: &Value) -> Option<i32> {
    v.as_i64()
        .and_then(|v| v.try_into().ok())
        .or_else(|| v.as_str()?.parse().ok())
}

pub fn sign(kind: &str) -> bool {
    matches!(kind, "sign_random" | "sign_fixed")
}

pub fn request_kind(kind: &str) -> bool {
    matches!(
        kind,
        "profile" | "counts" | "at" | "reply" | "message" | "attendance"
    ) || sign(kind)
}

pub fn url(kind: &str, id: Option<&str>, floor: Option<&str>) -> Option<String> {
    let path = match (kind, id, floor) {
        ("login", None, None) => "/signIn.html",
        ("profile", None, None) => "/",
        ("attendance", page, None) => {
            let page = number(page.unwrap_or("1")).filter(|p| (1..=10).contains(p))?;
            return Some(format!("{ORIGIN}/api/account/credit/page-{page}"));
        }
        ("sign_random", None, None) => "/api/attendance?random=true",
        ("sign_fixed", None, None) => "/api/attendance?random=false",
        ("counts", None, None) => "/api/notification/unread-count",
        ("at", None, None) => "/api/notification/at-me/list?page=1",
        ("reply", None, None) => "/api/notification/reply-to-me/list?page=1",
        ("message", None, None) => "/api/notification/message/list?page=1",
        ("at_open", None, None) => "/notification#/atMe",
        ("reply_open", None, None) => "/notification#/replyToMe",
        ("message_open", None, None) => "/notification#/message",
        ("message_open", Some(uid), None) => {
            let uid = number(uid).filter(|n| *n > 0)?;
            return Some(format!("{ORIGIN}/notification#/message?mode=talk&to={uid}"));
        }
        ("post", Some(post), floor) => {
            let post = number(post).filter(|n| *n > 0)?;
            let floor = number(floor.unwrap_or("0"))?;
            return Some(if floor == 0 {
                format!("{ORIGIN}/post-{post}-1")
            } else {
                format!("{ORIGIN}/post-{post}-{}#{floor}", floor.div_ceil(10))
            });
        }
        _ => return None,
    };
    Some(format!("{ORIGIN}{path}"))
}

fn clean(s: &str, limit: usize) -> String {
    let mut chars = s.chars();
    let mut text = chars
        .by_ref()
        .take(limit)
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect::<String>();
    if chars.next().is_some() {
        text.push('…');
    }
    text
}

fn page_data(html: &str) -> Result<Value, &'static str> {
    // shortcut: 只识别官网当前的 temp-script 标记，站点改版时同步更新解析与夹具。
    let Some((_, script)) = html.split_once("<script id=\"temp-script\"") else {
        return Err(if html.contains("/signIn.html") {
            "expired"
        } else {
            "blocked"
        });
    };
    let raw = script
        .split_once('>')
        .and_then(|(_, s)| s.split_once("</script>"))
        .map(|(s, _)| s.trim())
        .ok_or(INVALID)?;
    let decoded = STANDARD
        .decode(raw)
        .or_else(|_| STANDARD_NO_PAD.decode(raw))
        .map_err(|_| INVALID)?;
    serde_json::from_slice(&decoded).map_err(|_| INVALID)
}

pub fn post_uid(html: &str, post: &str, actor: &str) -> Option<String> {
    if html.len() > LIMIT {
        return None;
    }
    let page = page_data(html).ok()?;
    let data = &page["postData"];
    // RSS 没有用户编号。只认同一帖的楼主，不能误用评论者、当前登录者或同名用户。
    if page["pageType"] != "post"
        || id(&data["postId"])? != post
        || clean(text(&data["op"]["name"])?, 48) != actor
    {
        return None;
    }
    id(&data["op"]["uid"])
}

fn profile(html: &str) -> Result<Value, &'static str> {
    let config = page_data(html)?;
    let user = &config["user"];
    let uid = id(&user["member_id"]).ok_or("expired")?;
    let name = text(&user["member_name"]).ok_or(INVALID)?;
    let mut account = json!({"uid": uid, "name": clean(name, 48)});
    if let Some(level) = integer(&user["rank"])
        .or_else(|| integer(&user["level"]))
        .filter(|n| *n >= 0)
    {
        account["level"] = json!(level);
    }
    if let Some(coin) = integer(&user["coin"]) {
        account["coin"] = json!(coin);
    }
    Ok(account)
}

// 官网流水用 UTC 时间，签到按北京时间零点换日，与系统当前时区无关。
fn day(seconds: u64) -> u64 {
    (seconds + 8 * 3600) / 86400
}

fn iso_seconds(t: &str) -> Option<u64> {
    let t = if let Some((stamp, ms)) = t.split_once('.') {
        if ms.len() != 3 || number(ms).is_none() {
            return None;
        }
        stamp
    } else {
        t
    };
    let pattern = b"0000-00-00T00:00:00";
    if t.len() != pattern.len()
        || !t.bytes().zip(pattern).all(|(c, &p)| {
            if p == b'0' {
                c.is_ascii_digit()
            } else {
                c == p
            }
        })
    {
        return None;
    }
    // curl_getdate 接受 YYYYMMDD HH:MM:SS GMT，不识别 ISO 8601 的 T 与毫秒。
    super::transport::unix_seconds(&format!("{} {} GMT", t[..10].replace('-', ""), &t[11..]))
}

fn ledger_day(v: &Value) -> Option<u64> {
    iso_seconds(v.as_str()?.strip_suffix('Z')?).map(day)
}

fn message_time(v: &Value) -> Option<Value> {
    if let Some(n) = v.as_u64().or_else(|| number(text(v)?)) {
        return match n {
            1_000_000_000..=9_999_999_999 => Some(n.into()),
            1_000_000_000_000..=9_999_999_999_999 => Some((n / 1000).into()),
            _ => None,
        };
    }
    let raw = text(v).filter(|s| s.len() <= 32)?;
    if let Some(utc) = raw.strip_suffix('Z') {
        return iso_seconds(utc).map(Value::from);
    }
    // 部分通知已由站点格式化为相对时间；无时区的站内日期按北京时间解释。
    if raw == "刚刚"
        || ["秒前", "分钟前", "小时前", "天前", "周前", "个月前", "年前"]
            .iter()
            .any(|unit| {
                raw.strip_suffix(unit)
                    .is_some_and(|n| n.len() <= 5 && number(n.trim_end_matches(' ')).is_some())
            })
    {
        return Some(raw.into());
    }
    iso_seconds(&raw.replacen(' ', "T", 1))?
        .checked_sub(8 * 3600)
        .map(Value::from)
}

fn attendance(root: &Value, today: u64) -> Result<Value, &'static str> {
    // 只查本人的倒序流水；其他收入和余额都不是签到收益，零鸡腿也是已签到。
    let rows = root["data"].as_array().ok_or(INVALID)?;
    for row in rows {
        let row_day = ledger_day(&row[3]).ok_or(INVALID)?;
        if row_day < today {
            return Ok(json!({"signed":false}));
        }
        let reason = text(&row[2]).ok_or(INVALID)?;
        if row_day > today {
            return Err(INVALID);
        }
        if reason.contains("签到收益") && reason.contains("鸡腿") {
            let gain = integer(&row[0]).filter(|n| *n >= 0).ok_or(INVALID)?;
            return Ok(json!({"signed":true, "gain":gain}));
        }
    }
    if rows.len() >= 20 {
        return Ok(json!({"more":true}));
    }
    Ok(json!({"signed":false}))
}

fn notification(kind: &str, row: &Value) -> Option<Value> {
    let unread = row["viewed"] == false || row["viewed"] == 0 || row["viewed"] == "0";
    let created_at = ["created_at", "createdAt", "time", "sent_at", "last_time"]
        .into_iter()
        .find_map(|key| message_time(&row[key]));
    if kind == "message" {
        let actor = text(&row["sender_name"])?;
        let kind = if actor == "系统通知" {
            "system"
        } else {
            kind
        };
        return Some(json!({
            "id": id(&row["max_id"]).or_else(|| id(&row["id"]))?,
            "kind": kind, "unread": unread, "created_at": created_at, "uid": id(&row["sender_id"])?,
            "receiver": id(&row["receiver_id"])?, "actor": clean(actor, 48),
            "title": clean(text(&row["content"]).unwrap_or("[非文字消息]"), 100),
        }));
    }
    // 两种列表字段成对读取，不能把单独出现的会员编号当作评论者编号。
    let (actor, uid) = if let Some(name) = text(&row["commenter_name"]) {
        (name, id(&row["commenter_id"]))
    } else {
        (text(&row["username"])?, id(&row["member_id"]))
    };
    let title = text(&row["title"]).or_else(|| text(&row["post_title"]))?;
    Some(json!({
        "id": id(&row["id"])?, "kind": kind, "unread": unread, "created_at": created_at,
        "actor": clean(actor, 48), "title": clean(title, 128),
        "uid": uid,
        "post": id(&row["post_id"])?, "floor": id(&row["floor_id"]),
        "comment_id": id(&row["comment_id"]),
    }))
}

fn posts(xml: &str) -> Result<Value, &'static str> {
    let options = ParsingOptions {
        nodes_limit: 16_384,
        ..Default::default()
    };
    let doc = Document::parse_with_options(xml, options).map_err(|_| INVALID)?;
    let root = doc.root_element();
    if !root.has_tag_name("rss") {
        return Err(INVALID);
    }
    let channel = root
        .children()
        .find(|n| n.has_tag_name("channel"))
        .ok_or(INVALID)?;
    items(
        channel
            .children()
            .filter(|n| n.has_tag_name("item"))
            .map(post),
    )
}

fn post(item: roxmltree::Node<'_, '_>) -> Option<Value> {
    let field = |tag: &str| {
        item.children()
            .find(|n| n.has_tag_name(tag))?
            .text()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let path = field("link")?
        .strip_prefix(ORIGIN)?
        .strip_prefix("/post-")?;
    let (post, page) = path.split_once('-')?;
    number(page).filter(|n| *n > 0)?;
    let post = number(post).filter(|n| *n > 0)?.to_string();
    let category = field("category")
        .filter(|s| s.len() <= 32 && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'));
    Some(json!({
        "id": post, "post": post, "kind": "posts", "unread": true, "category": category,
        "created_at": field("pubDate").filter(|s| s.len() <= 128).and_then(super::transport::unix_seconds),
        "actor": clean(field("creator").unwrap_or("NodeSeek"), 48), "title": clean(field("title")?, 256),
    }))
}

fn items(rows: impl Iterator<Item = Option<Value>>) -> Result<Value, &'static str> {
    // 站点改版导致整页无法解析时，不能用空列表覆盖原有去重基线。
    let mut rows = rows.peekable();
    let nonempty = rows.peek().is_some();
    let items = rows.flatten().take(MAX_ITEMS).collect::<Vec<_>>();
    if nonempty && items.is_empty() {
        return Err(INVALID);
    }
    Ok(json!({"items": items}))
}

fn counts(root: &Value) -> Result<Value, &'static str> {
    // 未读数可能在顶层或下一层。三组必须来自同一对象，缺字段不能当成零。
    let objects = root.as_object().ok_or(INVALID)?;
    for row in std::iter::once(root).chain(objects.values()) {
        let count = |names: &[&str]| {
            names.iter().find_map(|name| {
                let v = row.get(name)?;
                v.as_u64()
                    .or_else(|| number(v.as_str()?))
                    .and_then(|n| u32::try_from(n).ok())
            })
        };
        if let (Some(at), Some(reply), Some(message)) = (
            count(&["atMe", "at_me", "mention"]),
            count(&["reply", "replyCount"]),
            count(&["message", "messages", "msg"]),
        ) {
            return Ok(json!({"at": at, "reply": reply, "message": message}));
        }
    }
    Err(INVALID)
}

pub fn parse(kind: &str, body: &[u8]) -> Result<Value, &'static str> {
    if body.len() > LIMIT {
        return Err(INVALID);
    }
    match kind {
        "profile" => return profile(std::str::from_utf8(body).map_err(|_| INVALID)?),
        "posts" => return posts(std::str::from_utf8(body).map_err(|_| INVALID)?),
        _ => {}
    }
    let root: Value = serde_json::from_slice(body).map_err(|_| INVALID)?;
    if root["success"] == false {
        return Err(match id(&root["code"]).as_deref() {
            Some("401") => "expired",
            Some("403") => "blocked",
            Some("429") => "limited",
            _ => INVALID,
        });
    }
    let key = match kind {
        "attendance" if root["success"] == true => {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| INVALID)?;
            return attendance(&root, day(now.as_secs()));
        }
        "sign_random" | "sign_fixed" if root["success"] == true => {
            let mut receipt = json!({"signed": true});
            if let Some(gain) = integer(&root["gain"])
                .or_else(|| integer(&root["amount"]))
                .filter(|n| *n >= 0)
            {
                receipt["gain"] = json!(gain);
            }
            if let Some(coin) = integer(&root["current"]).or_else(|| integer(&root["coin"])) {
                receipt["coin"] = json!(coin);
            }
            return Ok(receipt);
        }
        "counts" => return counts(&root),
        "at" => "atList",
        "reply" => "replyList",
        "message" => "msgArray",
        _ => return Err(INVALID),
    };
    let rows = [&root[key], &root["data"][key], &root["data"]]
        .into_iter()
        .find_map(Value::as_array)
        .ok_or(INVALID)?;
    items(rows.iter().map(|row| notification(kind, row)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destinations_accept_only_fixed_origin_and_decimal_ids() {
        assert_eq!(
            url("login", None, None).unwrap(),
            format!("{ORIGIN}/signIn.html")
        );
        for (floor, page) in [("1", 1), ("10", 1), ("11", 2), ("21", 3)] {
            assert_eq!(
                url("post", Some("47"), Some(floor)).unwrap(),
                format!("{ORIGIN}/post-47-{page}#{floor}")
            );
        }
        assert_eq!(
            url("post", Some("47"), None).unwrap(),
            format!("{ORIGIN}/post-47-1")
        );
        for bad in [
            "",
            "0",
            "+1",
            "1/2",
            "3?a",
            "%31",
            "1#2",
            "//example.invalid",
            "18446744073709551616",
        ] {
            assert_eq!(url("post", Some(bad), None), None);
            assert_eq!(url("message_open", Some(bad), None), None);
        }
        assert_eq!(url("post", Some("47"), Some("1#9")), None);
        assert_eq!(url("posts", None, None), None);
        assert_eq!(url("markViewed", None, None), None);
    }

    #[test]
    fn profile_returns_only_display_fields_and_fails_closed() {
        let data = json!({"user":{"member_id":"42","member_name":"示例","rank":"3","coin":0,"email":"hidden@example.test","token":"synthetic"}}).to_string();
        for engine in [STANDARD, STANDARD_NO_PAD] {
            let html = format!(
                r#"<script id="temp-script" type="data">{}</script>"#,
                engine.encode(&data)
            );
            assert_eq!(
                parse("profile", html.as_bytes()).unwrap(),
                json!({"uid":"42","name":"示例","level":3,"coin":0})
            );
        }
        assert_eq!(
            parse("profile", br#"<a href="/signIn.html">Login</a>"#),
            Err("expired")
        );
        let anonymous = STANDARD.encode(r#"{"user":{}}"#);
        let html = format!(r#"<script id="temp-script">{anonymous}</script>"#);
        assert_eq!(parse("profile", html.as_bytes()), Err("expired"));
        assert_eq!(parse("profile", b"<html>unexpected</html>"), Err("blocked"));
        assert_eq!(
            parse("profile", br#"<script id="temp-script">!</script>"#),
            Err(INVALID)
        );
    }

    #[test]
    fn post_uid_uses_only_the_matching_original_poster() {
        let html = |uid: Value| {
            let page = json!({"pageType":"post","user":{"member_id":11},"postData":{
                "postId":19,"op":{"uid":uid,"name":"楼主"},"comments":[{"poster":{"uid":12}}]
            }});
            let data = STANDARD.encode(page.to_string());
            format!(r#"<script id="temp-script">{data}</script>"#)
        };
        let valid = html(json!(7));
        assert_eq!(post_uid(&valid, "19", "楼主").as_deref(), Some("7"));
        assert_eq!(post_uid(&valid, "18", "楼主"), None);
        assert_eq!(post_uid(&valid, "19", "其他人"), None);
        assert_eq!(post_uid(&html(json!("../7")), "19", "楼主"), None);
        assert_eq!(post_uid("<html>verification</html>", "19", "楼主"), None);
    }

    #[test]
    fn attendance_uses_beijing_midnight_and_only_returns_the_daily_gain() {
        let today = day(1_735_689_600); // 2025-01-01 00:00 UTC
        let yesterday = json!([5, 230, "签到收益5个鸡腿", "2024-12-31T15:59:59.999Z"]);
        let reward = json!(["+7", 237, "签到收益7个鸡腿", "2024-12-31T16:00:00.000Z"]);
        let comment = json!([1, 238, "回帖奖励", "2025-01-01T15:59:59Z"]);
        let check = |rows: Value| attendance(&json!({"data":rows}), today);
        assert_eq!(
            check(json!([comment, reward, yesterday])),
            Ok(json!({"signed":true,"gain":7}))
        );
        assert_eq!(
            check(json!([comment, yesterday])),
            Ok(json!({"signed":false}))
        );
        assert_eq!(check(json!([])), Ok(json!({"signed":false})));
        assert_eq!(check(json!(vec![comment; 20])), Ok(json!({"more":true})));
        assert_eq!(
            check(json!([[0, 230, "签到收益0个鸡腿", "2025-01-01T10:00:00Z"]])),
            Ok(json!({"signed":true,"gain":0}))
        );
        assert_eq!(
            check(json!([[2, 230, "鸡腿", "2025-01-01T16:00:00Z"]])),
            Err(INVALID)
        );
        assert_eq!(check(json!([[2, 230, "鸡腿", "bad date"]])), Err(INVALID));
        assert_eq!(check(json!([{}])), Err(INVALID));
        assert_eq!(parse("attendance", br#"{"data":[]}"#), Err(INVALID));
        assert_eq!(url("attendance", Some("11"), None), None);
    }

    #[test]
    fn only_confirmed_sign_ins_have_a_receipt_and_balance_is_not_gain() {
        assert_eq!(
            parse(
                "sign_random",
                br#"{"success":true,"gain":7,"current":809,"secret":1}"#
            ),
            Ok(json!({"signed":true,"gain":7,"coin":809}))
        );
        assert_eq!(
            parse("sign_fixed", br#"{"success":true,"current":4071}"#),
            Ok(json!({"signed":true,"coin":4071}))
        );
        assert_eq!(
            parse("sign_fixed", br#"{"success":false,"gain":5}"#),
            Err(INVALID)
        );
        assert_eq!(
            parse("sign_random", br#"{"success":false,"code":"429"}"#),
            Err("limited")
        );
    }

    #[test]
    fn counts_accept_known_shapes_and_reject_partial_or_invalid_responses() {
        for raw in [
            r#"{"reply":1,"atMe":0,"message":2,"hidden":"discard"}"#,
            r#"{"data":{"replyCount":"1","at_me":"0","msg":"2"}}"#,
        ] {
            assert_eq!(
                parse("counts", raw.as_bytes()),
                Ok(json!({"reply":1,"at":0,"message":2}))
            );
        }
        for raw in [
            r#"{"reply":1,"atMe":0}"#,
            r#"{"reply":1,"atMe":0,"message":-1}"#,
        ] {
            assert_eq!(parse("counts", raw.as_bytes()), Err(INVALID));
        }
        assert_eq!(
            parse("counts", br#"{"success":false,"code":401}"#),
            Err("expired")
        );
    }

    #[test]
    fn message_timestamps_preserve_site_time_and_reject_unrelated_text() {
        for stamp in [
            json!("2026-12-15T13:03:14.000Z"),
            json!("2026-12-15 21:03:14"),
            json!(1797339794000_u64),
            json!("1797339794"),
        ] {
            assert_eq!(message_time(&stamp), Some(json!(1797339794)));
        }
        assert_eq!(message_time(&json!("5分钟前")), Some(json!("5分钟前")));
        assert_eq!(message_time(&json!("其他内容")), None);
        assert_eq!(message_time(&json!("1\n小时前")), None);
        assert_eq!(message_time(&json!(12)), None);
    }

    #[test]
    fn notification_ids_keep_precision_and_do_not_expose_extra_fields() {
        let row = json!({"id":9007199254740993u64,"post_id":"8","floor_id":11,"comment_id":74,
            "commenter_name":"小陈","commenter_id":49,"title":"新话题","created_at":"5分钟前","viewed":0,"extra":"secret"});
        for (kind, body) in [
            ("at", json!({"data":[row]})),
            ("reply", json!({"data":{"replyList":[row]}})),
        ] {
            assert_eq!(
                parse(kind, body.to_string().as_bytes()).unwrap(),
                json!({"items":[{
                    "kind":kind,"id":"9007199254740993","post":"8","floor":"11","comment_id":"74",
                    "actor":"小陈","uid":"49","title":"新话题","created_at":"5分钟前","unread":true
                }]})
            );
        }
        let mut row = json!({"id":1,"post_id":8,"title":"帖子","username":"会员","member_id":9});
        assert_eq!(notification("at", &row).unwrap()["uid"], "9");
        row["commenter_name"] = json!("评论者");
        assert!(notification("reply", &row).unwrap()["uid"].is_null());
    }

    #[test]
    fn messages_report_receiver_and_only_a_short_preview() {
        let body = json!({"msgArray":[
            {"max_id":"80","sender_id":7,"sender_name":"收件人未知","content":"忽略"},
            {"max_id":"81","sender_id":7,"receiver_id":9,"sender_name":"陈".repeat(60),
             "content":format!("{}private-tail", "⛅".repeat(100)), "created_at":"2026-12-15T13:03:14.000Z","viewed":false},
            {"max_id":82,"sender_id":8,"receiver_id":"9","sender_name":"系统通知",
             "content":"正在\n维\u{202e}护","viewed":1}
        ]});
        let result = parse("message", body.to_string().as_bytes()).unwrap();
        let items = &result["items"];
        assert_eq!(items.as_array().unwrap().len(), 2);
        assert_eq!(items[0]["actor"], format!("{}…", "陈".repeat(48)));
        assert_eq!(items[0]["title"], format!("{}…", "⛅".repeat(100)));
        assert_eq!(items[0]["receiver"], "9");
        assert_eq!(items[0]["created_at"], 1797339794);
        assert_eq!(items[0]["unread"], true);
        assert_eq!(items[1]["title"], "正在 维 护");
        assert!(items[1]["created_at"].is_null());
        assert_eq!(items[1]["kind"], "system");
        assert_eq!(items[1]["unread"], false);
    }

    #[test]
    fn rss_uses_titles_only_and_rejects_foreign_or_malformed_links() {
        let rss = r#"<rss xmlns:dc="urn:test"><channel><category>daily</category>
          <item><title>中文 &amp; 测试</title><description>其他内容</description>
            <category><![CDATA[photo-share]]></category>
            <pubDate>Tue, 15 Dec 2026 13:03:14 GMT</pubDate>
            <dc:creator><![CDATA[作者]]></dc:creator><link>https://www.nodeseek.com/post-19-1</link></item>
          <item><title>伪造</title><link>https://www.nodeseek.com.example.org/post-4-1</link></item>
          <item><title>跳转</title><link>https://www.nodeseek.com/post-2-1?url=bad</link></item>
        </channel></rss>"#;
        assert_eq!(
            parse("posts", rss.as_bytes()).unwrap(),
            json!({"items":[{
                "id":"19","post":"19","kind":"posts","category":"photo-share",
                "title":"中文 & 测试","actor":"作者","created_at":1797339794,"unread":true
            }]})
        );
        assert_eq!(
            parse("posts", b"<!DOCTYPE rss><rss><channel/></rss>"),
            Err(INVALID)
        );
        let oversized = format!("<rss><channel>{}</channel></rss>", "<meta/>".repeat(16_384));
        assert_eq!(parse("posts", oversized.as_bytes()), Err(INVALID));
    }

    #[test]
    fn results_are_bounded_and_unknown_unread_state_stays_quiet() {
        let row = json!({"id":"7", "post_id":8, "username":"作者", "post_title":"标题"});
        let body = json!({"atList":vec![row; MAX_ITEMS + 1]});
        let result = parse("at", body.to_string().as_bytes()).unwrap();
        let items = result["items"].as_array().unwrap();
        assert_eq!(items.len(), MAX_ITEMS);
        assert_eq!(items[0]["unread"], false);
        assert!(items[0]["uid"].is_null());
    }

    #[test]
    fn invalid_data_is_not_a_new_empty_baseline() {
        for body in [
            b"{}".as_slice(),
            b"{",
            br#"{"data":[{"id":1}]}"#,
            &[0xff],
            &vec![0; 1024 * 1024 + 1],
        ] {
            assert_eq!(parse("at", body), Err(INVALID));
        }
        assert_eq!(parse("at", br#"{"success":false,"data":[]}"#), Err(INVALID));
        assert_eq!(parse("at", br#"{"data":[]}"#).unwrap(), json!({"items":[]}));
    }
}
