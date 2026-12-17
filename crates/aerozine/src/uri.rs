use crate::model::Server;

pub const MAX_URI_LEN: usize = 8192;
const PLAYER_PREFIX: &str = "roblox-player:1+launchmode:";
const ROBLOX_SCHEME: &str = "roblox://";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchUri<'a> {
    Player(&'a str),
    DeepLink(&'a str),
}

pub fn validate_player_uri(arg: &str) -> Option<&str> {
    let ok = arg.len() <= MAX_URI_LEN
        && arg.get(..PLAYER_PREFIX.len()).is_some_and(|p| p.eq_ignore_ascii_case(PLAYER_PREFIX))
        && arg.bytes().all(|b| b.is_ascii_graphic() && !b"\"'^&|<>".contains(&b));
    ok.then_some(arg)
}

pub fn validate_deep_link(arg: &str) -> Option<&str> {
    let ok = arg.len() <= MAX_URI_LEN
        && arg.get(..ROBLOX_SCHEME.len()).is_some_and(|p| p.eq_ignore_ascii_case(ROBLOX_SCHEME))
        && arg.bytes().all(|b| b.is_ascii_graphic() && !b"\"'^|<>".contains(&b));
    ok.then_some(arg)
}

pub fn classify(arg: &str) -> Option<LaunchUri<'_>> {
    if let Some(u) = validate_player_uri(arg) {
        return Some(LaunchUri::Player(u));
    }
    validate_deep_link(arg).map(LaunchUri::DeepLink)
}

pub fn browser_tracker_id(uri: &str) -> Option<i64> {
    uri.split('+')
        .find_map(|p| p.strip_prefix("browsertrackerid:"))?
        .parse()
        .ok()
}

pub fn place_and_server(uri: &str) -> (Option<i64>, Server) {
    let Some(rest) = uri.get(..14).filter(|p| p.eq_ignore_ascii_case("roblox-player:")).map(|_| &uri[14..]) else {
        return (deep_link_place_id(uri), Server::Public);
    };
    let Some(encoded) = rest.split('+').find_map(|part| part.strip_prefix("placelauncherurl:")) else {
        return (None, Server::Public);
    };
    let decoded = percent_decode(encoded);
    let Some((_, query)) = decoded.split_once('?') else {
        return (None, Server::Public);
    };
    let mut place_id = None;
    let mut request = None;
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        if k.eq_ignore_ascii_case("placeId") {
            place_id = v.parse::<i64>().ok().filter(|n| *n > 0);
        } else if k.eq_ignore_ascii_case("request") {
            request = Some(v);
        }
    }
    let server = match request {
        Some("RequestGameJob") => Server::Specific,
        Some("RequestPrivateGame") => Server::Private,
        Some("RequestFollowUser") => Server::Friend(None),
        _ => Server::Public,
    };
    (place_id, server)
}

fn deep_link_place_id(uri: &str) -> Option<i64> {
    let (_, query) = uri.split_once('?').or_else(|| {
        uri.get(..ROBLOX_SCHEME.len())
            .filter(|p| p.eq_ignore_ascii_case(ROBLOX_SCHEME))
            .map(|_| ("", &uri[ROBLOX_SCHEME.len()..]))
    })?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k.eq_ignore_ascii_case("placeId")
        {
            return v.parse::<i64>().ok().filter(|n| *n > 0);
        }
    }
    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_classifier_rejects_malicious() {
        let good = "roblox-player:1+launchmode:play+gameinfo:abc_123+placelauncherurl:https%3A%2F%2Fwww.roblox.com%2FGame%2FPlaceLauncher.ashx%3Frequest%3DRequestGame%26placeId%3D2753915549+browsertrackerid:42";
        assert_eq!(classify(good), Some(LaunchUri::Player(good)));
        assert_eq!(browser_tracker_id(good), Some(42));
        assert_eq!(place_and_server(good), (Some(2753915549), Server::Public));

        let deep = "roblox://experiences/start?placeId=1818&gameInstanceId=abc-123";
        assert_eq!(classify(deep), Some(LaunchUri::DeepLink(deep)));
        assert_eq!(place_and_server(deep), (Some(1818), Server::Public));
        let upper = "ROBLOX://placeId=1818";
        assert_eq!(place_and_server(upper), (Some(1818), Server::Public));

        for bad in [
            "",
            "https://roblox.com",
            "roblox-player:1+launchmode:play&calc",
            "roblox-player:1+launchmode:play|whoami",
            "roblox-player:1+launchmode:play\"+evil",
            "roblox-player:1+launchmode:play'evil",
            "roblox-player:1+launchmode:play^evil",
            "roblox-player:1+launchmode:play<evil>",
            "roblox-player:1+launchmode:play --extra",
            "roblox-player:1+launchmode:play\n",
            "roblox://experiences/start?placeId=1&cmd=a|b",
        ] {
            assert_eq!(classify(bad), None, "must reject {bad:?}");
        }
        let oversized = format!("{PLAYER_PREFIX}{}", "a".repeat(MAX_URI_LEN));
        assert_eq!(classify(&oversized), None);
    }
}
