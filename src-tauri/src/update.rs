//! Looks for a newer Rekko for Linux on GitHub.

use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::Duration;

const LATEST: &str = "https://api.github.com/repos/toscani-tenekeu/rekko-for-linux/releases/latest";
const RELEASES: &str = "https://github.com/toscani-tenekeu/rekko-for-linux/releases/";

/// The download `check_update` found, for `open_update`.
#[derive(Default)]
pub struct UpdateState(pub Mutex<Option<String>>);

/// The tag and the download for this system's package format (.deb or .rpm),
/// or the release page. Only addresses on the project's release pages are kept.
pub fn parse(release: &Value, kind: &str) -> Option<(String, String)> {
    let tag = release["tag_name"].as_str()?.to_string();
    let asset = release["assets"].as_array().and_then(|assets| {
        assets.iter().find_map(|a| {
            let name = a["name"].as_str()?;
            let url = a["browser_download_url"].as_str()?;
            (!kind.is_empty() && name.ends_with(&format!(".{kind}"))).then(|| url.to_string())
        })
    });
    let url = asset.or_else(|| release["html_url"].as_str().map(str::to_string))?;
    url.starts_with(RELEASES).then_some((tag, url))
}

pub fn check(kind: &str) -> Result<(String, String), String> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).build();
    let body: Value = agent
        .get(LATEST)
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", "Rekko")
        .call()
        .map_err(|e| format!("GitHub didn't answer ({e})"))?
        .into_json()
        .map_err(|e| e.to_string())?;
    parse(&body, kind).ok_or_else(|| "No release found.".to_string())
}

pub fn answer(tag: &str) -> Value {
    json!({ "tag": tag, "available": true })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_package_for_this_system() {
        let r = json!({
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/toscani-tenekeu/rekko-for-linux/releases/tag/v0.2.0",
            "assets": [
                { "name": "Rekko_0.2.0_amd64.deb", "browser_download_url": "https://github.com/toscani-tenekeu/rekko-for-linux/releases/download/v0.2.0/Rekko_0.2.0_amd64.deb" },
                { "name": "Rekko-0.2.0-1.x86_64.rpm", "browser_download_url": "https://github.com/toscani-tenekeu/rekko-for-linux/releases/download/v0.2.0/Rekko-0.2.0-1.x86_64.rpm" }
            ]
        });
        assert!(parse(&r, "rpm").unwrap().1.ends_with(".rpm"));
        assert!(parse(&r, "deb").unwrap().1.ends_with(".deb"));
        assert!(parse(&r, "").unwrap().1.ends_with("/tag/v0.2.0"));
    }

    #[test]
    fn refuses_other_sites() {
        let r = json!({ "tag_name": "v9", "html_url": "https://example.com/x", "assets": [] });
        assert!(parse(&r, "deb").is_none());
    }
}
