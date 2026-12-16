use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::App;
use crate::model::{LookBase, Settings, Theme};

pub const FILE: &str = "launch.json";
const SCHEMA: u32 = 1;
const QA_TRUST_S: u64 = 12 * 60 * 60;

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct LaunchProfile {
    pub schema: u32,
    pub written_at: u64,
    pub live: Option<String>,
    pub live_at: Option<u64>,
    pub ask_browser_links: bool,
    pub needs_db: bool,
    pub qa_locked: bool,
    pub stay_in_tray: bool,
    pub look: CardLook,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CardLook {
    pub light: Option<bool>,
    pub corners: u8,
    pub accent: String,
    pub language: String,
    #[serde(skip)]
    pub reduced: Option<bool>,
}

impl Default for CardLook {
    fn default() -> Self {
        Self { light: Some(false), corners: 100, accent: String::new(), language: String::new(), reduced: None }
    }
}

impl CardLook {
    pub fn of(v: &Settings) -> Self {
        let light = match v.theme {
            Theme::Dark => Some(false),
            Theme::Light => Some(true),
            Theme::System => None,
            Theme::Custom => Some(v.look.base == LookBase::Light),
        };
        Self { light, corners: v.corners, accent: v.accent.clone(), language: v.language.clone(), reduced: None }
    }
}

impl LaunchProfile {
    fn from_app(s: &App, v: &Settings, now: u64) -> Self {
        let (live, live_at) = s.update.latest_with_age();
        Self {
            schema: SCHEMA,
            written_at: now,
            live,
            live_at,
            ask_browser_links: v.ask_browser_links,
            needs_db: v.mods_on || crate::mods::lanes::wanted(v.gpu).is_some(),
            qa_locked: crate::qa::locked(&s.db),
            stay_in_tray: v.stay_in_tray_after_link,
            look: CardLook::of(v),
        }
    }

    pub fn allows_fast_launch(&self, qa_build: bool, now: u64) -> bool {
        let qa_ok = !qa_build || (!self.qa_locked && now.saturating_sub(self.written_at) < QA_TRUST_S);
        self.schema == SCHEMA && !self.ask_browser_links && !self.needs_db && qa_ok
    }
}

pub fn read(dir: &Path) -> Option<LaunchProfile> {
    let bytes = std::fs::read(dir.join(FILE)).ok()?;
    serde_json::from_slice::<LaunchProfile>(&bytes).ok().filter(|p| p.schema == SCHEMA)
}

fn write_atomic(dir: &Path, p: &LaunchProfile) -> std::io::Result<()> {
    let tmp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec(p)?)?;
    std::fs::rename(tmp, dir.join(FILE))
}

pub fn refresh(s: &App) {
    let v = match s.db.settings() {
        Ok(v) => v,
        Err(e) => return log::warn!("launch profile not refreshed: settings unreadable: {e}"),
    };
    let now = crate::commands::now_secs();
    let old = read(&s.data_dir);
    let mut fresh = LaunchProfile::from_app(s, &v, now);
    if fresh.live.is_none()
        && let Some(old) = &old
    {
        fresh.live.clone_from(&old.live);
        fresh.live_at = old.live_at;
    }
    let same = old.is_some_and(|old| LaunchProfile { written_at: now, ..old } == fresh);
    if !same && let Err(e) = write_atomic(&s.data_dir, &fresh) {
        log::warn!("launch profile not written: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("roalt-profile-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn plain() -> LaunchProfile {
        LaunchProfile { schema: SCHEMA, written_at: 1_000, stay_in_tray: true, ..Default::default() }
    }

    #[test]
    fn round_trips_and_rejects_bad_files() {
        let d = dir();
        assert_eq!(read(&d), None, "missing");
        let p = LaunchProfile { live: Some("version-abc".into()), live_at: Some(900), ..plain() };
        write_atomic(&d, &p).unwrap();
        assert_eq!(read(&d), Some(p));
        assert!(!d.join(format!("{FILE}.tmp")).exists());
        std::fs::write(d.join(FILE), b"{not json").unwrap();
        assert_eq!(read(&d), None, "corrupt");
        std::fs::write(d.join(FILE), br#"{"schema":0,"stayInTray":true}"#).unwrap();
        assert_eq!(read(&d), None, "older schema");
        std::fs::write(d.join(FILE), br#"{"schema":1}"#).unwrap();
        assert_eq!(read(&d).map(|p| p.stay_in_tray), Some(false), "missing fields take defaults");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn fast_launch_only_when_nothing_needs_the_database() {
        let now = 2_000;
        assert!(plain().allows_fast_launch(false, now));
        assert!(!LaunchProfile { ask_browser_links: true, ..plain() }.allows_fast_launch(false, now));
        assert!(!LaunchProfile { needs_db: true, ..plain() }.allows_fast_launch(false, now));
        assert!(!LaunchProfile { schema: 0, ..plain() }.allows_fast_launch(false, now));
        assert!(plain().allows_fast_launch(true, now), "a QA build trusts a recent unlocked profile");
        assert!(!LaunchProfile { qa_locked: true, ..plain() }.allows_fast_launch(true, now));
        assert!(!plain().allows_fast_launch(true, 1_000 + QA_TRUST_S), "a QA build distrusts an old profile");
        assert!(LaunchProfile { qa_locked: true, ..plain() }.allows_fast_launch(false, now), "the QA lock means nothing on stable");
    }
}
