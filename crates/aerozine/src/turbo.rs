use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::card::Look;

pub const CONFIG_FILE: &str = "aerozine.json";
const SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TurboConfig {
    pub enabled: bool,
    pub dgpu_prewake: bool,
    pub dns_prewarm: bool,
    pub prefetch_vm: bool,
    pub eco_qos_opt_out: bool,
    pub gpu_preference_high: bool,
    pub turbo_updater: bool,
    pub resident_daemon: bool,
}

impl Default for TurboConfig {
    fn default() -> Self {
        Self::turbo()
    }
}

impl TurboConfig {
    pub fn turbo() -> Self {
        Self {
            enabled: true,
            dgpu_prewake: true,
            dns_prewarm: true,
            prefetch_vm: true,
            eco_qos_opt_out: true,
            gpu_preference_high: true,
            turbo_updater: true,
            resident_daemon: true,
        }
    }

    pub fn safe() -> Self {
        Self {
            enabled: false,
            dgpu_prewake: false,
            dns_prewarm: false,
            prefetch_vm: false,
            eco_qos_opt_out: false,
            gpu_preference_high: false,
            turbo_updater: false,
            resident_daemon: false,
        }
    }

    pub fn effective_dgpu_prewake(&self) -> bool {
        self.enabled && self.dgpu_prewake
    }

    pub fn effective_dns_prewarm(&self) -> bool {
        self.enabled && self.dns_prewarm
    }

    pub fn effective_prefetch_vm(&self) -> bool {
        self.enabled && self.prefetch_vm
    }

    pub fn effective_eco_qos_opt_out(&self) -> bool {
        self.enabled && self.eco_qos_opt_out
    }

    pub fn effective_gpu_preference_high(&self) -> bool {
        self.enabled && self.gpu_preference_high
    }

    pub fn effective_turbo_updater(&self) -> bool {
        self.enabled && self.turbo_updater
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AerozineConfig {
    pub schema: u32,
    pub turbo: TurboConfig,
    pub look: Look,
    pub live_version: Option<String>,
    pub live_checked_at: Option<u64>,
    pub protocol_hold: bool,
}

impl Default for AerozineConfig {
    fn default() -> Self {
        Self {
            schema: SCHEMA,
            turbo: TurboConfig::turbo(),
            look: Look::default(),
            live_version: None,
            live_checked_at: None,
            protocol_hold: false,
        }
    }
}

pub fn default_data_dir() -> PathBuf {
    std::env::var_os("AEROZINE_DATA_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Aerozine")))
        .unwrap_or_else(|| std::env::temp_dir().join("Aerozine"))
}

pub fn load_config(data_dir: &Path) -> AerozineConfig {
    let Ok(bytes) = std::fs::read(data_dir.join(CONFIG_FILE)) else {
        return AerozineConfig::default();
    };
    serde_json::from_slice::<AerozineConfig>(&bytes)
        .ok()
        .filter(|c| c.schema == SCHEMA)
        .unwrap_or_default()
}

pub fn save_config(data_dir: &Path, cfg: &AerozineConfig) -> std::io::Result<()> {
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    std::fs::create_dir_all(data_dir)?;
    let mut cfg = cfg.clone();
    cfg.schema = SCHEMA;
    let bytes = serde_json::to_vec_pretty(&cfg).map_err(std::io::Error::other)?;
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = data_dir.join(format!("{CONFIG_FILE}.tmp-{}-{seq}", std::process::id()));
    std::fs::write(&tmp, &bytes)?;
    std::fs::rename(&tmp, data_dir.join(CONFIG_FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_mode_disables_all_turbo_tweaks() {
        let t = TurboConfig::turbo();
        assert!(t.effective_dgpu_prewake());
        assert!(t.effective_dns_prewarm());
        assert!(t.effective_prefetch_vm());
        assert!(t.effective_eco_qos_opt_out());
        assert!(t.effective_gpu_preference_high());
        assert!(t.effective_turbo_updater());

        let s = TurboConfig::safe();
        assert!(!s.effective_dgpu_prewake());
        assert!(!s.effective_dns_prewarm());
        assert!(!s.effective_prefetch_vm());
        assert!(!s.effective_eco_qos_opt_out());
        assert!(!s.effective_gpu_preference_high());
        assert!(!s.effective_turbo_updater());

        let disabled_master = TurboConfig { enabled: false, ..TurboConfig::turbo() };
        assert!(!disabled_master.effective_dgpu_prewake());
        assert!(!disabled_master.effective_turbo_updater());
        assert!(!disabled_master.effective_eco_qos_opt_out());
    }

    #[test]
    fn config_round_trips_and_handles_corrupt_json() {
        let dir = std::env::temp_dir().join(format!("aerozine-cfg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load_config(&dir), AerozineConfig::default());

        let cfg = AerozineConfig { turbo: TurboConfig::safe(), protocol_hold: true, ..AerozineConfig::default() };
        save_config(&dir, &cfg).unwrap();
        assert_eq!(load_config(&dir), cfg);

        std::fs::write(dir.join(CONFIG_FILE), b"{broken").unwrap();
        assert_eq!(load_config(&dir), AerozineConfig::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
