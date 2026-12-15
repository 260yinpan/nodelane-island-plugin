//! 只生成固定的站内目标，返回给 Lua 的信息限于展示字段和去重所需的编号。
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use roxmltree::{Document, ParsingOptions};
use serde_json::{Value, json};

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

pub fn url(kind: &str, id: Option<&str>, floor: Option<&str>) -> Option<String> {
    let path = match (kind, id, floor) {
        ("login", None, None) => "/signIn.html",
        ("profile", None, None) => "/",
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

fn profile(html: &str) -> Result<Value, &'static str> {
    // shortcut: 只识别首页当前的 temp-script 标记，站点改版时同步更新解析与夹具。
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
    let config: Value = serde_json::from_slice(&decoded).map_err(|_| INVALID)?;
    let user = &config["user"];
    let uid = id(&user["member_id"]).ok_or("expired")?;
    let name = text(&user["member_name"]).ok_or(INVALID)?;
    Ok(json!({"uid": uid, "name": clean(name, 48)}))
}

fn notification(kind: &str, row: &Value) -> Option<Value> {
    let unread = row["viewed"] == false || row["viewed"] == 0 || row["viewed"] == "0";
    if kind == "message" {
        let actor = text(&row["sender_name"])?;
        let kind = if actor == "系统通知" {
            "system"
        } else {
            kind
        };
        return Some(json!({
            "id": id(&row["max_id"]).or_else(|| id(&row["id"]))?,
            "kind": kind, "unread": unread, "uid": id(&row["sender_id"])?,
            "receiver": id(&row["receiver_id"])?, "actor": clean(actor, 48),
            "title": clean(text(&row["content"]).unwrap_or("[非文字消息]"), 100),
        }));
    }
    let actor = text(&row["commenter_name"]).or_else(|| text(&row["username"]))?;
    let title = text(&row["title"]).or_else(|| text(&row["post_title"]))?;
    Some(json!({
        "id": id(&row["id"])?, "kind": kind, "unread": unread,
        "actor": clean(actor, 48), "title": clean(title, 128),
        "uid": id(&row["commenter_id"]).or_else(|| id(&row["member_id"])),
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
    Some(json!({
        "id": post, "post": post, "kind": "posts", "unread": true,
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

pub fn parse(kind: &str, body: &[u8]) -> Result<Value, &'static str> {
    if body.len() > LIMIT {
        return Err(INVALID);
    }
    let key = match kind {
        "profile" => return profile(std::str::from_utf8(body).map_err(|_| INVALID)?),
        "posts" => return posts(std::str::from_utf8(body).map_err(|_| INVALID)?),
        "at" => "atList",
        "reply" => "replyList",
        "message" => "msgArray",
        _ => return Err(INVALID),
    };
    let root: Value = serde_json::from_slice(body).map_err(|_| INVALID)?;
    if root["success"] == false {
        return Err(match id(&root["code"]).as_deref() {
            Some("401") => "expired",
            Some("403") => "blocked",
            Some("429") => "limited",
            _ => INVALID,
        });
    }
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
        let data = json!({"user":{"member_id":"42","member_name":"示例","email":"hidden@example.test","token":"synthetic"}}).to_string();
        for engine in [STANDARD, STANDARD_NO_PAD] {
            let html = format!(
                r#"<script id="temp-script" type="data">{}</script>"#,
                engine.encode(&data)
            );
            assert_eq!(
                parse("profile", html.as_bytes()).unwrap(),
                json!({"uid":"42","name":"示例"})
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
    fn notification_ids_keep_precision_and_do_not_expose_extra_fields() {
        let row = json!({"id":9007199254740993u64,"post_id":"8","floor_id":11,"comment_id":74,
            "commenter_name":"小陈","commenter_id":49,"title":"新话题","viewed":0,"extra":"secret"});
        for (kind, body) in [
            ("at", json!({"data":[row]})),
            ("reply", json!({"data":{"replyList":[row]}})),
        ] {
            assert_eq!(
                parse(kind, body.to_string().as_bytes()).unwrap(),
                json!({"items":[{
                    "kind":kind,"id":"9007199254740993","post":"8","floor":"11","comment_id":"74",
                    "actor":"小陈","uid":"49","title":"新话题","unread":true
                }]})
            );
        }
    }

    #[test]
    fn messages_report_receiver_and_only_a_short_preview() {
        let body = json!({"msgArray":[
            {"max_id":"80","sender_id":7,"sender_name":"收件人未知","content":"忽略"},
            {"max_id":"81","sender_id":7,"receiver_id":9,"sender_name":"陈".repeat(60),
             "content":format!("{}private-tail", "⛅".repeat(100)), "viewed":false},
            {"max_id":82,"sender_id":8,"receiver_id":"9","sender_name":"系统通知",
             "content":"正在\n维\u{202e}护","viewed":1}
        ]});
        let result = parse("message", body.to_string().as_bytes()).unwrap();
        let items = &result["items"];
        assert_eq!(items.as_array().unwrap().len(), 2);
        assert_eq!(items[0]["actor"], format!("{}…", "陈".repeat(48)));
        assert_eq!(items[0]["title"], format!("{}…", "⛅".repeat(100)));
        assert_eq!(items[0]["receiver"], "9");
        assert_eq!(items[0]["unread"], true);
        assert_eq!(items[1]["title"], "正在 维 护");
        assert_eq!(items[1]["kind"], "system");
        assert_eq!(items[1]["unread"], false);
    }

    #[test]
    fn rss_uses_titles_only_and_rejects_foreign_or_malformed_links() {
        let rss = r#"<rss xmlns:dc="urn:test"><channel>
          <item><title>中文 &amp; 测试</title><description>其他内容</description>
            <dc:creator><![CDATA[作者]]></dc:creator><link>https://www.nodeseek.com/post-19-1</link></item>
          <item><title>伪造</title><link>https://www.nodeseek.com.example.org/post-4-1</link></item>
          <item><title>跳转</title><link>https://www.nodeseek.com/post-2-1?url=bad</link></item>
        </channel></rss>"#;
        assert_eq!(
            parse("posts", rss.as_bytes()).unwrap(),
            json!({"items":[{
                "id":"19","post":"19","kind":"posts","title":"中文 & 测试","actor":"作者","unread":true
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
