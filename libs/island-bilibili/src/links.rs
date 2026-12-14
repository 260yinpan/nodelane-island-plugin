//! 消息页、作品和评论定位。入库和交给浏览器前都校验站内地址。
use super::messages::id;
use serde_json::Value;

pub(super) fn web(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .or_else(|| url.strip_prefix("//"))?;
    let (domain, path) = rest.split_once('/')?;
    if !matches!(
        domain,
        "www.bilibili.com"
            | "t.bilibili.com"
            | "space.bilibili.com"
            | "live.bilibili.com"
            | "member.bilibili.com"
            | "message.bilibili.com"
            | "account.bilibili.com"
            | "b23.tv"
    ) || path.is_empty()
        || rest.len() > 1536
        || rest.contains(['\\', '"', '<', '>'])
        || rest.contains(|c: char| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(format!("https://{rest}"))
}

pub(super) fn target(source: &str, v: &Value) -> Option<String> {
    if source == "whisper" {
        let mid = id(&v["talker_id"])?;
        let group = if v["is_follow"] == 0 { "unfollow/" } else { "" };
        return Some(format!(
            "https://message.bilibili.com/#/whisper/{group}mid{mid}"
        ));
    }
    if source == "sys_msg" {
        // 系统正文使用 #{文案}{"地址"}，不解析私信或评论中的任意外链。
        if let Some(link) = ["url", "uri", "jump_url"]
            .iter()
            .find_map(|k| web(v[*k].as_str()?))
        {
            return Some(link);
        }
        let body = v["content"].as_str()?;
        return body
            .split("}{")
            .skip(1)
            .find_map(|s| web(s.split_once('}')?.0.trim_matches('"')))
            .or_else(|| body.split_whitespace().find_map(web));
    }
    let item = &v["item"];
    let Some(mut url) = item["uri"].as_str().and_then(web) else {
        return if source == "like" {
            Some(format!(
                "https://message.bilibili.com/#/love/{}",
                id(&v["id"])?
            ))
        } else {
            None
        };
    };
    // 与网页消息中心保持一致，已有锚点或弹幕定位时不覆盖。
    let anchor = if source == "like" {
        "item_id"
    } else {
        "source_id"
    };
    if !url.contains('#')
        && !url.contains("dmid=")
        && let Some(reply) = id(&item[anchor]).filter(|s| s != "0")
    {
        url.push_str("#reply");
        url.push_str(&reply);
    }
    web(&url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_bilibili_destinations_are_opened() {
        for bad in [
            "https://www.bilibili.com@evil.invalid/a",
            "//www.bilibili.com.evil.invalid/",
            "file:///a",
            "https://www.bilibili.com/\\evil",
            "https://www.bilibili.com/a\nb",
        ] {
            assert!(web(bad).is_none());
        }
        let reply = json!({"item":{"uri":"//www.bilibili.com/video/BV123","source_id":9007199254740993u64}});
        assert_eq!(
            target("reply", &reply).unwrap(),
            "https://www.bilibili.com/video/BV123#reply9007199254740993"
        );
        let sys = json!({"content":"#{查看}{\"https://member.bilibili.com/platform/home\"}"});
        assert_eq!(
            target("sys_msg", &sys).unwrap(),
            "https://member.bilibili.com/platform/home"
        );
        assert_eq!(
            target("whisper", &json!({"talker_id":5,"is_follow":0})).unwrap(),
            "https://message.bilibili.com/#/whisper/unfollow/mid5"
        );
    }
}
