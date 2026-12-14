//! 应用内更新：自动检查 GitHub 公开 release，确认有更新后下载 `rust-launcher.exe`，
//! 核对同页的 SHA-256，退出时由 PowerShell 替换可执行文件并重启（参考 Winc 的升级流程）。

use std::path::PathBuf;

use crate::i18n;
use crate::platform;

/// GitHub 仓库（公开，release 的 exe 与 .sha256 附件用于更新）。
pub const REPO: &str = "canwdev/rust-launcher";
/// 当前版本号（来自 Cargo.toml）。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub tag: String,
    pub exe_url: String,
    pub sha_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Downloaded {
    pub version: String,
    pub path: PathBuf,
    pub sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    Latest,
    Found(UpdateInfo),
    Downloading {
        version: String,
    },
    Ready(Downloaded),
    Failed(String),
}

/// 检查 GitHub 最新 release；只有比当前版本新时才返回更新信息。
/// 读公开的 releases.atom（不走有配额限制的 API，公开仓库也能稳定升级）。
pub fn check() -> Result<Option<UpdateInfo>, String> {
    let url = format!("https://github.com/{REPO}/releases.atom");
    let body = platform::http_get(&url, &[("Accept", "application/atom+xml")])?;
    let text = String::from_utf8_lossy(&body);
    parse_feed(&text, VERSION)
}

fn parse_feed(feed: &str, current: &str) -> Result<Option<UpdateInfo>, String> {
    let Some(entry_at) = feed.find("<entry>") else {
        return Ok(None);
    };
    let entry = &feed[entry_at..];
    let entry = entry.find("</entry>").map_or(entry, |end| &entry[..end]);
    let tag = if let Some(start) = entry.find("<title>") {
        let rest = &entry[start + "<title>".len()..];
        rest.find("</title>")
            .map(|end| rest[..end].trim().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };
    if tag.is_empty() {
        return Err(i18n::pick("发布列表里没有版本号", "No version in release feed").to_string());
    }
    let version = tag.trim().trim_start_matches(['v', 'V']).to_string();
    if !is_newer(&version, current) {
        return Ok(None);
    }
    let base = format!("https://github.com/{REPO}/releases/download/{tag}");
    Ok(Some(UpdateInfo {
        version,
        tag: tag.trim().to_string(),
        exe_url: format!("{base}/rust-launcher.exe"),
        sha_url: format!("{base}/rust-launcher.exe.sha256"),
    }))
}

/// 版本号数字段比较（忽略前缀 v 和非数字后缀）。
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let parse = |text: &str| -> Vec<u64> {
        text.trim()
            .trim_start_matches(['v', 'V'])
            .split('.')
            .map(|part| {
                let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
                digits.parse::<u64>().unwrap_or(0)
            })
            .collect()
    };
    let (mut a, mut b) = (parse(candidate), parse(current));
    while a.len() < b.len() {
        a.push(0);
    }
    while b.len() < a.len() {
        b.push(0);
    }
    a > b
}

/// 下载并核对更新包，写进临时目录。
pub fn download(info: &UpdateInfo) -> Result<Downloaded, String> {
    let sha_body = platform::http_get(&info.sha_url, &[])?;
    let sha_text = String::from_utf8_lossy(&sha_body);
    let expected = sha_text
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(i18n::pick("更新校验文件格式不正确", "Invalid checksum file").to_string());
    }
    let exe = platform::http_get(&info.exe_url, &[])?;
    let actual = sha256_hex(&exe);
    if actual != expected {
        return Err(
            i18n::pick("更新包校验失败", "Update checksum verification failed").to_string(),
        );
    }
    let dir = std::env::temp_dir().join("rust-launcher-update");
    std::fs::create_dir_all(&dir).map_err(|e| {
        i18n::choose(
            format!("建更新目录失败：{e}"),
            format!("Failed to create update folder: {e}"),
        )
    })?;
    let path = dir.join(format!("rust-launcher-{}.exe", info.version));
    std::fs::write(&path, &exe).map_err(|e| {
        i18n::choose(
            format!("写更新包失败：{e}"),
            format!("Failed to write update package: {e}"),
        )
    })?;
    Ok(Downloaded {
        version: info.version.clone(),
        path,
        sha256: actual,
    })
}

/// 启动独立更新进程：等本进程退出后替换可执行文件并重启。
pub fn install_after_exit(downloaded: &Downloaded) -> Result<(), String> {
    install_impl(downloaded)
}

#[cfg(windows)]
fn install_impl(downloaded: &Downloaded) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe().map_err(|e| {
        i18n::choose(
            format!("找不到程序路径：{e}"),
            format!("Cannot locate executable: {e}"),
        )
    })?;
    Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(include_str!("updater/update.ps1"))
        .env(
            "RUST_LAUNCHER_UPDATE_PARENT",
            std::process::id().to_string(),
        )
        .env("RUST_LAUNCHER_UPDATE_SOURCE", &downloaded.path)
        .env("RUST_LAUNCHER_UPDATE_TARGET", &exe)
        .env("RUST_LAUNCHER_UPDATE_SHA256", &downloaded.sha256)
        .env("RUST_LAUNCHER_UPDATE_RELAUNCH", "1")
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            i18n::choose(
                format!("启动更新进程失败：{e}"),
                format!("Failed to start updater: {e}"),
            )
        })?;
    Ok(())
}

#[cfg(not(windows))]
fn install_impl(_downloaded: &Downloaded) -> Result<(), String> {
    Err(i18n::pick(
        "这个平台还不支持自动安装更新",
        "Automatic updates are not supported on this platform",
    )
    .to_string())
}

/// SHA-256，小写十六进制（不引外部依赖）。
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().take(16).enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        let add = [a, b, c, d, e, f, g, hh];
        for (slot, value) in h.iter_mut().zip(add) {
            *slot = slot.wrapping_add(value);
        }
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn version_compare_handles_v_prefix_and_lengths() {
        assert!(is_newer("0.1.1", "0.1.0"));
        assert!(is_newer("v0.2", "0.1.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(is_newer("1.0.0", "0.9.9"));
    }

    #[test]
    #[ignore]
    fn live_release_check_works() {
        let result = check().expect("能连上 GitHub release API");
        assert!(result.is_none(), "当前 release 与本地版本相同或更旧");
    }

    #[test]
    #[ignore]
    fn live_download_verifies_release_asset() {
        let tag = format!("v{VERSION}");
        let base = format!("https://github.com/{REPO}/releases/download/{tag}");
        let info = UpdateInfo {
            version: VERSION.to_string(),
            tag,
            exe_url: format!("{base}/rust-launcher.exe"),
            sha_url: format!("{base}/rust-launcher.exe.sha256"),
        };
        let downloaded = download(&info).expect("能下载并核对发布包");
        let bytes = std::fs::read(&downloaded.path).expect("下载文件在");
        assert_eq!(sha256_hex(&bytes), downloaded.sha256);
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("rust-launcher-update"));
    }

    #[test]
    fn parses_latest_feed_and_builds_asset_urls() {
        let feed = r#"<feed>
          <entry>
            <link rel="alternate" type="text/html" href="https://github.com/canwdev/rust-launcher/releases/tag/v0.2.0"/>
            <title>v0.2.0</title>
          </entry>
        </feed>"#;
        let info = parse_feed(feed, "0.1.0").expect("能解析").expect("有更新");
        assert_eq!(info.version, "0.2.0");
        assert_eq!(info.tag, "v0.2.0");
        assert_eq!(
            info.exe_url,
            format!("https://github.com/{REPO}/releases/download/v0.2.0/rust-launcher.exe")
        );
        assert!(info.sha_url.ends_with("rust-launcher.exe.sha256"));
        assert!(parse_feed(feed, "0.2.0").expect("能解析").is_none());
    }
}
