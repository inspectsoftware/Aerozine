use serde::Deserialize;

pub const DEFAULT_VERSION_URL: &str = "https://clientsettingscdn.roblox.com/v2/client-version/WindowsPlayer";
pub const DEFAULT_SETUP_BASE: &str = "https://setup.rbxcdn.com/";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientVersionResponse {
    pub version: String,
    pub client_version_upload: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub md5: String,
    pub packed_size: u64,
    pub raw_size: u64,
}

pub fn is_version(s: &str) -> bool {
    s.strip_prefix("version-")
        .is_some_and(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

pub fn is_md5(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn is_safe_package_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && !name.contains("..")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

pub fn parse_manifest(text: &str) -> Result<Vec<Package>, String> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let header = lines.next().ok_or_else(|| "empty manifest".to_owned())?;
    if header != "v0" {
        return Err(format!("unsupported manifest header: {header}"));
    }
    let mut out = Vec::new();
    while let Some(name) = lines.next() {
        if !is_safe_package_name(name) {
            return Err(format!("unsafe package name in manifest: {name}"));
        }
        let md5 = lines.next().ok_or_else(|| format!("manifest truncated after {name}"))?.to_ascii_lowercase();
        let packed = lines.next().ok_or_else(|| format!("manifest missing packed size for {name}"))?;
        let raw = lines.next().ok_or_else(|| format!("manifest missing raw size for {name}"))?;
        if !is_md5(&md5) {
            return Err(format!("invalid md5 for {name}: {md5}"));
        }
        let packed_size = packed.parse::<u64>().map_err(|_| format!("invalid packed size for {name}: {packed}"))?;
        let raw_size = raw.parse::<u64>().map_err(|_| format!("invalid raw size for {name}: {raw}"))?;
        out.push(Package { name: name.to_owned(), md5, packed_size, raw_size });
    }
    if out.is_empty() {
        return Err("manifest contained no packages".to_owned());
    }
    Ok(out)
}

pub fn package_subdir(name: &str) -> Option<&'static str> {
    match name {
        "RobloxApp.zip" | "WebView2.zip" => Some(""),
        "WebView2RuntimeInstaller.zip" => Some("WebView2RuntimeInstaller"),
        "shaders.zip" => Some("shaders"),
        "ssl.zip" => Some("ssl"),
        "content-avatar.zip" => Some("content/avatar"),
        "content-configs.zip" => Some("content/configs"),
        "content-fonts.zip" => Some("content/fonts"),
        "content-models.zip" => Some("content/models"),
        "content-sky.zip" => Some("content/sky"),
        "content-sounds.zip" => Some("content/sounds"),
        "content-textures2.zip" => Some("content/textures"),
        "content-textures3.zip" => Some("PlatformContent/pc/textures"),
        "content-terrain.zip" => Some("PlatformContent/pc/terrain"),
        "content-platform-fonts.zip" => Some("PlatformContent/pc/fonts"),
        "content-platform-dictionaries.zip" => Some("PlatformContent/pc/shared_compression_dictionaries"),
        "extracontent-places.zip" => Some("ExtraContent/places"),
        "extracontent-luapackages.zip" => Some("ExtraContent/LuaPackages"),
        "extracontent-translations.zip" => Some("ExtraContent/translations"),
        "extracontent-models.zip" => Some("ExtraContent/models"),
        "extracontent-textures.zip" => Some("ExtraContent/textures"),
        _ => None,
    }
}

pub fn dynamic_subdir(name: &str) -> Option<String> {
    if !is_safe_package_name(name) {
        return None;
    }
    if let Some(known) = package_subdir(name) {
        return Some(known.to_owned());
    }
    let stem = name.strip_suffix(".zip")?;
    if let Some(rest) = stem.strip_prefix("content-")
        && !rest.is_empty()
    {
        return Some(format!("content/{rest}"));
    }
    if let Some(rest) = stem.strip_prefix("extracontent-")
        && !rest.is_empty()
    {
        return Some(format!("ExtraContent/{rest}"));
    }
    None
}

pub fn should_skip(name: &str, turbo_skips: bool, webview2_present: bool) -> bool {
    if name.eq_ignore_ascii_case("RobloxPlayerInstaller.exe") || name.eq_ignore_ascii_case("RobloxPlayerLauncher.exe") {
        return turbo_skips;
    }
    if name.eq_ignore_ascii_case("WebView2RuntimeInstaller.zip") {
        return turbo_skips && webview2_present;
    }
    !name.ends_with(".zip")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_manifest_format() {
        let txt = "v0\nRobloxApp.zip\n8b26d046e8044fc19ce50a9fdaaf12a7\n144236594\n181872171\nshaders.zip\nf91cd197a51d19e9e07523ceff393cea\n17907713\n113541142\nRobloxPlayerInstaller.exe\nb765e782fd526dd5953a2bbdb7f042a1\n13890000\n13890000\n";
        let pkgs = parse_manifest(txt).unwrap();
        assert_eq!(pkgs.len(), 3);
        assert_eq!(pkgs[0].name, "RobloxApp.zip");
        assert_eq!(pkgs[0].packed_size, 144_236_594);
        assert_eq!(pkgs[1].raw_size, 113_541_142);
        assert_eq!(package_subdir("RobloxApp.zip"), Some(""));
        assert_eq!(package_subdir("content-platform-dictionaries.zip"), Some("PlatformContent/pc/shared_compression_dictionaries"));
        assert_eq!(package_subdir("content-textures3.zip"), Some("PlatformContent/pc/textures"));
    }

    #[test]
    fn turbo_skip_respects_webview2_presence() {
        assert!(should_skip("RobloxPlayerInstaller.exe", true, false));
        assert!(!should_skip("RobloxPlayerInstaller.exe", false, true));
        assert!(should_skip("WebView2RuntimeInstaller.zip", true, true));
        assert!(!should_skip("WebView2RuntimeInstaller.zip", true, false));
        assert!(!should_skip("WebView2RuntimeInstaller.zip", false, true));
        assert!(!should_skip("RobloxApp.zip", true, true));
    }
}
