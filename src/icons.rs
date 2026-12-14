//! 图标缓存：按「路径 + 修改时间」认一张图，最多留 [`CACHE_CAP`] 张。
//!
//! 抽图标是慢活（网络盘、大 exe、图标很多的 dll），所以放在一个后台线程里做：界面这一帧
//! 拿不到就先画占位图标，抽好了用 [`Waker`] 唤醒重画。缓存里同时记「抽不出来」的结果，
//! 免得每次重画都去问一遍。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use cpui::{Bitmap, Waker};

use crate::i18n;
use crate::platform;

/// 同时留在内存里的图标张数。64×64 RGBA 一张 16 KB，256 张约 4 MB；不设上限，条目一多就是几十 MB。
pub const CACHE_CAP: usize = 256;
/// 抽取尺寸：比最大档（54）大一点，缩小时由 CPUI 自己平均。
pub const ICON_PX: u32 = 64;

/// 一张图的身份：路径加修改时间，换了内容才算另一张。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    path: String,
    stamp: u64,
}

impl Key {
    fn of(path: &Path) -> Key {
        Key {
            path: path.to_string_lossy().into_owned(),
            stamp: stamp(path),
        }
    }
}

/// 文件的修改时间，取不到就当 0（路径不存在也会这样，图标照样缓存）。
fn stamp(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos() as u64)
}

struct Entry {
    bitmap: Option<Bitmap>,
    used: u64,
}

/// 缓存本体。淘汰按「最久没被用到」挑一个丢，条目数最多就是 `cap`。
struct Lru {
    map: HashMap<Key, Entry>,
    /// 已经排进队列、还没回来的。
    pending: HashSet<Key>,
    tick: u64,
    cap: usize,
}

impl Lru {
    fn new(cap: usize) -> Lru {
        Lru {
            map: HashMap::new(),
            pending: HashSet::new(),
            tick: 0,
            cap,
        }
    }

    /// 命中就刷新使用时间并返回；没命中返回 `None`（与「命中但抽不出来」区分开）。
    fn hit(&mut self, key: &Key) -> Option<Option<Bitmap>> {
        self.tick += 1;
        let tick = self.tick;
        let entry = self.map.get_mut(key)?;
        entry.used = tick;
        Some(entry.bitmap.clone())
    }

    fn put(&mut self, key: Key, bitmap: Option<Bitmap>) {
        self.pending.remove(&key);
        self.tick += 1;
        self.map.insert(
            key,
            Entry {
                bitmap,
                used: self.tick,
            },
        );
        while self.map.len() > self.cap {
            let Some(oldest) = self
                .map
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.map.remove(&oldest);
        }
    }
}

/// 后台回传的一项结果：图标身份与抽出来的位图（`None` 表示抽不出来）。
type IconDone = (Key, Option<Bitmap>);

/// 界面持有的图标缓存。
pub struct Icons {
    cache: RefCell<Lru>,
    /// 队列；没起线程（测试、演示数据）时是空的。
    jobs: RefCell<Option<Sender<Key>>>,
    done: RefCell<Option<Receiver<IconDone>>>,
}

impl Default for Icons {
    fn default() -> Icons {
        Icons {
            cache: RefCell::new(Lru::new(CACHE_CAP)),
            jobs: RefCell::new(None),
            done: RefCell::new(None),
        }
    }
}

impl Icons {
    /// 起后台线程并预取这些路径（最多 [`CACHE_CAP`] 条，多的排了也会被淘汰）。
    ///
    /// 只调用一次；测试与演示数据不调用，于是永远只画占位图标。
    pub fn start(&mut self, waker: Waker, prefetch: Vec<PathBuf>) {
        if self.jobs.borrow().is_some() {
            return;
        }
        let (job_tx, job_rx) = channel::<Key>();
        let (done_tx, done_rx) = channel::<IconDone>();
        let spawned = std::thread::Builder::new()
            .name(String::from("icons"))
            .spawn(move || {
                platform::init_worker_thread();
                // 队列断了（应用退出）就跟着结束。
                while let Ok(key) = job_rx.recv() {
                    let bitmap = load(Path::new(&key.path));
                    if done_tx.send((key, bitmap)).is_err() {
                        break;
                    }
                    waker.wake();
                }
            });
        if spawned.is_err() {
            // 起不了线程就只画占位图标，不影响别的功能。
            return;
        }
        for path in prefetch.into_iter().take(CACHE_CAP) {
            let key = Key::of(&path);
            let mut cache = self.cache.borrow_mut();
            if cache.map.contains_key(&key) || !cache.pending.insert(key.clone()) {
                continue;
            }
            if job_tx.send(key).is_err() {
                break;
            }
        }
        *self.jobs.borrow_mut() = Some(job_tx);
        *self.done.borrow_mut() = Some(done_rx);
    }

    /// 收下后台抽好的图标。放在 `ui()` 开头，一帧收一次。
    pub fn drain(&mut self) {
        let mut done = self.done.borrow_mut();
        let Some(rx) = done.as_mut() else {
            return;
        };
        let mut cache = self.cache.borrow_mut();
        while let Ok((key, bitmap)) = rx.try_recv() {
            cache.put(key, bitmap);
        }
    }

    /// 取一张图；没有就排进队列并返回 `None`（这一帧先画占位）。
    pub fn get(&self, path: &Path) -> Option<Bitmap> {
        let key = Key::of(path);
        let mut cache = self.cache.borrow_mut();
        if let Some(hit) = cache.hit(&key) {
            return hit;
        }
        if let Some(jobs) = self.jobs.borrow().as_ref()
            && cache.pending.insert(key.clone())
            && jobs.send(key).is_err()
        {
            // 线程没了：不改状态，下一帧再试。
        }
        None
    }

    /// 丢掉一张图的缓存，下次用时重新抽（「更新图标」用）。
    pub fn forget(&self, path: &Path) {
        let key = Key::of(path);
        let mut cache = self.cache.borrow_mut();
        cache.map.remove(&key);
        cache.pending.remove(&key);
    }

    /// 缓存的张数（含抽不出来的）。测试用。
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.cache.borrow().map.len()
    }
}

/// 把用户选的图标（图片、`.ico` 或程序/库里的第 `index` 个资源）收进
/// `rust-launcher-data/custom-icons/`，返回与 mygo 同形的相对路径。
///
/// 这样数据文件里的 `icon` 字段与 mygo 兼容：两边都能直接显示这张 PNG。
pub fn import_custom_icon(base: &Path, source: &Path, index: i32) -> Result<String, String> {
    export_icon(
        base,
        "custom-icons",
        source,
        index,
        i18n::pick("写自定义图标失败", "Failed to write custom icon"),
    )
}

/// 与 mygo 同形的自动图标缓存：抽出图标写成 PNG 放进 `cached-icons/`。
pub fn export_cached_icon(base: &Path, source: &Path) -> Result<String, String> {
    export_icon(
        base,
        "cached-icons",
        source,
        0,
        i18n::pick("写图标缓存失败", "Failed to write icon cache"),
    )
}

fn export_icon(
    base: &Path,
    folder: &str,
    source: &Path,
    index: i32,
    write_error: &str,
) -> Result<String, String> {
    let source_text = source.to_string_lossy();
    let ext = source
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let png = if ext == "png" {
        let data = fs::read(source).map_err(|e| {
            i18n::choose(
                format!("图标读不出来：{e}"),
                format!("Cannot read icon: {e}"),
            )
        })?;
        if data.len() > 8 * 1024 * 1024 {
            return Err(i18n::pick("图标文件太大", "Icon file is too large").to_string());
        }
        if Bitmap::from_png(&data).is_err() {
            return Err(String::from("这不是一张能读的 PNG 图片"));
        }
        data
    } else {
        let Some((w, h, rgba)) = platform::icon_rgba(&source_text, ICON_PX, index) else {
            return Err(if index > 0 {
                String::from("这个图标序号不存在")
            } else {
                String::from("这个文件里没有可用图标")
            });
        };
        encode_png_rgba(w, h, &rgba)
    };
    let dir = base.join(crate::store::DATA_DIR).join(folder);
    fs::create_dir_all(&dir).map_err(|e| {
        i18n::choose(
            format!("建图标目录失败：{e}"),
            format!("Failed to create icon folder: {e}"),
        )
    })?;
    let stem = source
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("icon"));
    let stem: String = stem
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c => c,
        })
        .take(48)
        .collect();
    let stem = if stem.trim().is_empty() {
        String::from("icon")
    } else {
        stem
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let name = format!(
        "{stem}-{stamp}-{}.png",
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    fs::write(dir.join(&name), png).map_err(|e| format!("{write_error}：{e}"))?;
    Ok(format!("./{}/{folder}/{name}", crate::store::DATA_DIR))
}

/// 最小 PNG 编码器（8 位 RGBA，zlib 存储块），不引外部依赖。
pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend(width.to_be_bytes());
    ihdr.extend(height.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    png_chunk(&mut out, b"IHDR", &ihdr);
    let stride = width as usize * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for y in 0..height as usize {
        raw.push(0);
        let start = y * stride;
        let end = (start + stride).min(rgba.len());
        raw.extend_from_slice(&rgba[start..end]);
    }
    let mut zlib = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 16);
    zlib.extend([0x78, 0x01]);
    let mut rest = raw.as_slice();
    loop {
        let chunk = rest.len().min(65_535);
        let last = chunk == rest.len();
        zlib.push(u8::from(last));
        zlib.extend((chunk as u16).to_le_bytes());
        zlib.extend((!(chunk as u16)).to_le_bytes());
        zlib.extend_from_slice(&rest[..chunk]);
        rest = &rest[chunk..];
        if last {
            break;
        }
    }
    zlib.extend(adler32(&raw).to_be_bytes());
    png_chunk(&mut out, b"IDAT", &zlib);
    png_chunk(&mut out, b"IEND", &[]);
    out
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_in = Vec::with_capacity(4 + data.len());
    crc_in.extend_from_slice(kind);
    crc_in.extend_from_slice(data);
    out.extend(crc32(&crc_in).to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

/// 后台线程里做的活：读图或抽图标，然后变成 `Bitmap`。
fn load(path: &Path) -> Option<Bitmap> {
    let png = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
    if png
        && let Ok(data) = std::fs::read(path)
        && let Ok(bitmap) = Bitmap::from_png(&data)
    {
        return Some(bitmap);
    }
    // `.ico`、`.exe`、`.lnk`、文件夹都交给 shell；它按文件类型给出图标。
    let (width, height, rgba) = platform::icon_rgba(&path.to_string_lossy(), ICON_PX, 0)?;
    Bitmap::from_rgba(width, height, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitmap() -> Bitmap {
        Bitmap::from_rgba(1, 1, vec![0u8, 0, 0, 255]).expect("1×1")
    }

    #[test]
    fn the_cache_stops_at_its_limit() {
        let icons = Icons::default();
        for index in 0..(CACHE_CAP + 10) {
            let key = Key {
                path: format!("C:\\icon-{index}.exe"),
                stamp: 0,
            };
            icons.cache.borrow_mut().put(key, Some(bitmap()));
        }
        assert_eq!(icons.len(), CACHE_CAP, "多出来的按最久没用的丢掉");

        // 最早那几张已经被淘汰，最后一张还在。
        let first = Key {
            path: String::from("C:\\icon-0.exe"),
            stamp: 0,
        };
        assert!(!icons.cache.borrow().map.contains_key(&first));
        let last = Key {
            path: format!("C:\\icon-{}.exe", CACHE_CAP + 9),
            stamp: 0,
        };
        assert!(icons.cache.borrow().map.contains_key(&last));
    }

    #[test]
    fn a_hit_keeps_the_bitmap_and_a_miss_waits() {
        // 不存在的路径：`Key::of` 得到的修改时间是 0，与手动 `put` 的 key 对得上。
        let path = Path::new("C:\\rust-launcher-test-no-such-file.exe");
        let icons = Icons::default();
        assert!(icons.get(path).is_none(), "第一次是未命中");

        icons.cache.borrow_mut().put(Key::of(path), Some(bitmap()));
        let hit = icons.get(path);
        assert_eq!(hit.map(|b| b.size()), Some((1, 1)));

        // 抽不出来的路径也算「命中」，不再反复排队。
        let bad_path = Path::new("C:\\rust-launcher-test-no-such-file.xyz");
        icons.cache.borrow_mut().put(Key::of(bad_path), None);
        assert!(icons.get(bad_path).is_none());
        assert_eq!(icons.len(), 2);
    }

    #[test]
    fn png_encoder_round_trips_through_cpui() {
        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 128,
        ];
        let png = encode_png_rgba(2, 2, &rgba);
        let bitmap = Bitmap::from_png(&png).expect("编出来的 PNG 能被 CPUI 读回");
        assert_eq!(bitmap.size(), (2, 2));
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn a_newer_modification_time_is_another_icon() {
        let key = Key {
            path: String::from("C:\\a.exe"),
            stamp: 1,
        };
        let other = Key {
            path: String::from("C:\\a.exe"),
            stamp: 2,
        };
        assert_ne!(key, other);
    }
    #[test]
    fn custom_icon_is_copied_into_the_data_folder() {
        let base = std::env::temp_dir().join(format!(
            "rust-launcher-icon-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        fs::create_dir_all(&base).expect("建临时目录");
        let source = base.join("pick.png");
        let png = encode_png_rgba(
            2,
            2,
            &[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        );
        fs::write(&source, png).expect("写源图");
        let stored = import_custom_icon(&base, &source, 0).expect("能收进自定义图标");
        assert!(
            stored.starts_with("./rust-launcher-data/custom-icons/"),
            "{stored}"
        );
        assert!(stored.ends_with(".png"));
        let full = base.join(stored.trim_start_matches("./"));
        assert!(full.exists(), "{}", full.display());
        let bytes = fs::read(&full).expect("读回图标");
        let bitmap = Bitmap::from_png(&bytes).expect("读者能解码");
        assert_eq!(bitmap.size(), (2, 2));
        assert!(import_custom_icon(&base, &base.join("missing.ico"), 0).is_err());
        let _ = fs::remove_dir_all(&base);
    }
}
