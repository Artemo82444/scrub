//! Инструменты анализа диска, «позаимствованные» у czkawka (Rust):
//! поиск дубликатов по содержимому (SHA-256), больших файлов, пустых файлов
//! и пустых папок. Ничего не удаляется насовсем: только в Корзину Windows,
//! системные каталоги защищены и не сканируются.

use crate::cleaner;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs::{self, File};
use std::io::Read;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use walkdir::WalkDir;

/// Режим инструментов.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolMode {
    Duplicates,
    BigFiles,
    EmptyFiles,
    EmptyFolders,
    OldDownloads,
    BrokenShortcuts,
    FolderSizes,
}

impl ToolMode {
    pub fn label(self) -> String {
        match self {
            ToolMode::Duplicates => crate::i18n::tr("Дубликаты файлов"),
            ToolMode::BigFiles => crate::i18n::tr("Большие файлы"),
            ToolMode::EmptyFiles => crate::i18n::tr("Пустые файлы"),
            ToolMode::EmptyFolders => crate::i18n::tr("Пустые папки"),
            ToolMode::OldDownloads => crate::i18n::tr("Старые загрузки"),
            ToolMode::BrokenShortcuts => crate::i18n::tr("Битые ярлыки"),
            ToolMode::FolderSizes => crate::i18n::tr("Размеры папок"),
        }
    }

    /// Можно ли удалять выбранные элементы этого режима (размеры папок — только просмотр).
    pub fn allows_delete(self) -> bool {
        self != ToolMode::FolderSizes
    }
}

/// Найденный файл или папка (для больших/пустых файлов, пустых папок и новых режимов).
#[derive(Debug, Clone)]
pub struct ToolItem {
    pub path: PathBuf,
    pub size: u64,
    /// Дополнительная подпись (например, причина «битого» ярлыка или число файлов в папке).
    pub note: String,
}

/// Группа файлов с одинаковым содержимым.
#[derive(Debug, Clone)]
pub struct DuplicateGroup {
    pub size: u64,
    pub hash: String,
    pub files: Vec<PathBuf>,
}

/// Итог сканирования.
#[derive(Debug, Clone)]
pub struct ToolScanResult {
    pub mode: ToolMode,
    pub folder: String,
    pub groups: Vec<DuplicateGroup>,
    pub items: Vec<ToolItem>,
    pub total_found: usize,
    pub total_bytes: u64,
    pub scanned_files: usize,
    pub scanned_dirs: usize,
    pub cancelled: bool,
    pub errors: usize,
}

impl ToolScanResult {
    /// Сколько «лишних» копий в группах дубликатов (всего файлов минус по одному на группу).
    pub fn duplicate_extra_count(&self) -> usize {
        self.groups
            .iter()
            .map(|g| g.files.len().saturating_sub(1))
            .sum()
    }

    /// Убирает успешно удалённые пути из результатов и пересчитывает итоги.
    pub fn remove_deleted(&mut self, deleted: &[PathBuf]) {
        if deleted.is_empty() {
            return;
        }
        let set: HashSet<&Path> = deleted.iter().map(|p| p.as_path()).collect();
        match self.mode {
            ToolMode::Duplicates => {
                for group in &mut self.groups {
                    group.files.retain(|f| !set.contains(f.as_path()));
                }
                self.groups.retain(|g| g.files.len() >= 2);
                self.total_found = self.groups.iter().map(|g| g.files.len()).sum();
                self.total_bytes = self
                    .groups
                    .iter()
                    .map(|g| {
                        g.size
                            .saturating_mul(g.files.len().saturating_sub(1) as u64)
                    })
                    .sum();
            }
            _ => {
                self.items.retain(|it| !set.contains(it.path.as_path()));
                self.total_found = self.items.len();
                self.total_bytes = self.items.iter().map(|it| it.size).sum();
            }
        }
    }
}

/// Итог перемещения выбранных файлов в Корзину.
#[derive(Debug, Clone)]
pub struct ToolDeleteOutcome {
    pub deleted: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, String)>,
    pub bytes: u64,
    pub cancelled: bool,
}

/// Папка по умолчанию для сканирования: `%USERPROFILE%\Downloads`
/// (если её нет — «Документы», иначе пустая строка).
pub fn default_folder() -> String {
    let Ok(profile) = env::var("USERPROFILE") else {
        return String::new();
    };
    let profile = PathBuf::from(profile);
    for name in ["Downloads", "Documents"] {
        let candidate = profile.join(name);
        if candidate.is_dir() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    String::new()
}

/// Нормализует путь для проверок: нижний регистр, `/` → `\`, без хвостового `\`.
fn norm(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// Системные каталоги, которые нельзя ни сканировать, ни удалять из них ничего.
fn protected_prefixes() -> Vec<String> {
    let mut prefixes: Vec<String> = Vec::new();
    for key in ["WINDIR", "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMDATA"] {
        if let Ok(val) = env::var(key) {
            let n = norm(Path::new(&val));
            if !n.is_empty() {
                prefixes.push(n);
            }
        }
    }
    // Служебные папки на диске с Windows: Корзина, точки восстановления и т.п.
    if let Ok(windir) = env::var("WINDIR") {
        let n = norm(Path::new(&windir));
        if let Some((drive, _)) = n.split_once(':') {
            for extra in [
                "$recycle.bin",
                "system volume information",
                "recovery",
                "perflogs",
            ] {
                prefixes.push(format!("{drive}:\\{extra}"));
            }
        }
    }
    prefixes
}

/// Путь находится внутри защищённого системного каталога (или равен ему)?
pub fn is_protected_path(path: &Path) -> bool {
    let n = norm(path);
    if n.is_empty() {
        return true;
    }
    // Корни дисков: `c:`, `d:` и т.д.
    let bytes = n.as_bytes();
    if bytes.len() <= 3 && bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }
    if cleaner::is_blacklisted(&n) {
        return true;
    }
    for prefix in protected_prefixes() {
        if n == prefix || n.starts_with(&format!("{prefix}\\")) {
            return true;
        }
    }
    // Саму программу и её файлы не предлагаем удалять.
    if let Ok(exe) = env::current_exe()
        && let Ok(exe) = fs::canonicalize(exe)
        && let Ok(p) = fs::canonicalize(path)
        && p == exe
    {
        return true;
    }
    false
}

/// Проверяет папку для сканирования. Возвращает причину отказа или `None`.
pub fn folder_block_reason(path: &Path) -> Option<String> {
    let n = norm(path);
    if n.is_empty() {
        return Some(crate::i18n::tr("путь не указан").to_string());
    }
    let bytes = n.as_bytes();
    if bytes.len() <= 3 && bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Some(
            crate::i18n::tr("корень диска целиком сканировать нельзя — выбери папку внутри")
                .to_string(),
        );
    }
    if cleaner::is_blacklisted(&n) {
        return Some(crate::i18n::tr("системный или защищённый путь").to_string());
    }
    for prefix in protected_prefixes() {
        if n == prefix || n.starts_with(&format!("{prefix}\\")) {
            return Some(crate::trf!("системный каталог ({prefix})"));
        }
    }
    None
}

/// Проверяет папку-исключение: полный локальный путь, не системный каталог.
/// Папка может ещё не существовать (например, кэш создастся позже).
pub fn validate_exclusion_folder(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return Err(crate::i18n::tr("Укажи папку-исключение.").to_string());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(crate::i18n::tr(
            "Укажи полный путь к папке-исключению (например, C:\\Users\\Имя\\Downloads\\Archive).",
        )
        .to_string());
    }
    if path.exists() && !path.is_dir() {
        return Err(crate::trf!("Это не папка: {}", path.display()));
    }
    if let Some(reason) = folder_block_reason(&path) {
        return Err(crate::trf!(
            "Исключение «{}» запрещено: {reason}.",
            path.display()
        ));
    }
    let cleaned = path.to_string_lossy().trim_end_matches('\\').to_string();
    Ok(cleaned)
}

/// Проверяет и нормализует папку, введённую пользователем.
pub fn validate_folder(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return Err(
            crate::i18n::tr("Укажи папку для сканирования (например, Загрузки).").to_string(),
        );
    }
    let path = PathBuf::from(trimmed);
    if !path.exists() {
        return Err(crate::trf!("Папка не найдена: {}", path.display()));
    }
    if !path.is_dir() {
        return Err(crate::trf!("Это не папка: {}", path.display()));
    }
    if let Some(reason) = folder_block_reason(&path) {
        return Err(crate::trf!(
            "Сканирование «{}» запрещено: {reason}.",
            path.display()
        ));
    }
    Ok(path)
}

// ---------------------------------------------------------------------------
// SHA-256 (чистый Rust, без внешних зависимостей)
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);

        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }

        while data.len() >= 64 {
            let block: &[u8; 64] = data[..64].try_into().unwrap();
            self.compress(block);
            data = &data[64..];
        }

        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;

        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

fn sha256_hex(hash: &[u8; 32]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(64);
    for b in hash {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Потоково считает SHA-256 файла (или первых `max_bytes` байт).
/// `Ok(None)` означает, что операция отменена.
fn hash_reader(
    mut reader: impl Read,
    max_bytes: Option<u64>,
    cancel: &AtomicBool,
) -> Result<Option<[u8; 32]>, String> {
    let mut hasher = Sha256::new();
    // Для префикса хватает 64 КБ, для полного файла читаем блоками по 256 КБ —
    // меньше системных вызовов без лишнего BufReader поверх собственного буфера.
    let buf_len = match max_bytes {
        Some(limit) => (limit.min(64 * 1024) as usize).max(4 * 1024),
        None => 256 * 1024,
    };
    let mut buf = vec![0u8; buf_len];
    let mut total = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let want = match max_bytes {
            Some(limit) => {
                if total >= limit {
                    break;
                }
                (limit - total).min(buf.len() as u64) as usize
            }
            None => buf.len(),
        };
        let n = reader
            .read(&mut buf[..want])
            .map_err(|e| crate::trf!("ошибка чтения: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok(Some(hasher.finalize()))
}

fn hash_file_prefix(
    path: &Path,
    max_bytes: u64,
    cancel: &AtomicBool,
) -> Result<Option<[u8; 32]>, String> {
    let file = File::open(path).map_err(|e| format!("{e}"))?;
    hash_reader(file, Some(max_bytes), cancel)
}

fn hash_file_full(path: &Path, cancel: &AtomicBool) -> Result<Option<[u8; 32]>, String> {
    let file = File::open(path).map_err(|e| format!("{e}"))?;
    hash_reader(file, None, cancel)
}

// ---------------------------------------------------------------------------
// Обход дерева
// ---------------------------------------------------------------------------

struct WalkStats {
    files: usize,
    dirs: usize,
    errors: usize,
    cancelled: bool,
}

/// Рекурсивно обходит папку, пропуская защищённые системные каталоги и симлинки.
fn scan_tree(
    root: &Path,
    cancel: &AtomicBool,
    mut on_file: impl FnMut(&Path, u64),
    mut on_dir: impl FnMut(&Path),
    mut on_tick: impl FnMut(usize, usize),
) -> WalkStats {
    let mut stats = WalkStats {
        files: 0,
        dirs: 0,
        errors: 0,
        cancelled: false,
    };
    let walker = WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !is_protected_path(e.path()));

    for entry in walker {
        if cancel.load(Ordering::Relaxed) {
            stats.cancelled = true;
            break;
        }
        let entry = match entry {
            Ok(e) => e,
            Err(_) => {
                stats.errors += 1;
                continue;
            }
        };
        if entry.depth() == 0 {
            continue;
        }
        let ft = entry.file_type();
        if ft.is_dir() {
            stats.dirs += 1;
            on_dir(entry.path());
        } else if ft.is_file() {
            match entry.metadata() {
                Ok(md) => {
                    stats.files += 1;
                    on_file(entry.path(), md.len());
                }
                Err(_) => stats.errors += 1,
            }
        }
        if (stats.files + stats.dirs).is_multiple_of(256) {
            on_tick(stats.files, stats.dirs);
        }
    }
    stats
}

// ---------------------------------------------------------------------------
// Сканирование
// ---------------------------------------------------------------------------

const PREFIX_HASH_BYTES: u64 = 64 * 1024;
pub const MAX_BIG_ITEMS: usize = 200;
const MAX_EMPTY_ITEMS: usize = 2000;
const MAX_EMPTY_FOLDER_ITEMS: usize = 1000;

/// Ищет дубликаты файлов: группировка по размеру → быстрый хэш первых 64 КБ →
/// полный SHA-256 для совпавших кандидатов.
pub fn scan_duplicates(
    root: &Path,
    min_size: u64,
    cancel: &AtomicBool,
    mut progress: impl FnMut(String),
) -> ToolScanResult {
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    let stats = scan_tree(
        root,
        cancel,
        |path, size| {
            if size > 0 && size >= min_size {
                by_size.entry(size).or_default().push(path.to_path_buf());
            }
        },
        |_| {},
        |files, dirs| {
            progress(crate::trf!(
                "Поиск дубликатов: просмотрено файлов — {files}, папок — {dirs}"
            ));
        },
    );

    let mut result = ToolScanResult {
        mode: ToolMode::Duplicates,
        folder: root.to_string_lossy().into_owned(),
        groups: Vec::new(),
        items: Vec::new(),
        total_found: 0,
        total_bytes: 0,
        scanned_files: stats.files,
        scanned_dirs: stats.dirs,
        cancelled: stats.cancelled,
        errors: stats.errors,
    };
    if result.cancelled {
        return result;
    }

    // Кандидаты: файлы, чей размер встретился хотя бы дважды.
    let mut candidates: Vec<(u64, PathBuf)> = Vec::new();
    for (size, files) in by_size {
        if files.len() >= 2 {
            for path in files {
                candidates.push((size, path));
            }
        }
    }
    // Ключ сортировки (размер + путь в нижнем регистре) считается один раз на файл.
    candidates.sort_by_cached_key(|(size, path)| (*size, path.to_string_lossy().to_lowercase()));

    if candidates.is_empty() {
        progress(crate::i18n::tr("Дубликаты по размеру не найдены.").to_string());
        return result;
    }

    // Этап 2: быстрый хэш первых 64 КБ.
    let total_candidates = candidates.len();
    let mut by_quick: HashMap<(u64, [u8; 32]), Vec<PathBuf>> = HashMap::new();
    for (idx, (size, path)) in candidates.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            result.cancelled = true;
            return result;
        }
        if idx % 8 == 0 {
            progress(crate::trf!(
                "Быстрый хэш: {idx} / {total_candidates} кандидатов по размеру"
            ));
        }
        match hash_file_prefix(&path, PREFIX_HASH_BYTES, cancel) {
            Ok(Some(h)) => by_quick.entry((size, h)).or_default().push(path),
            Ok(None) => {
                result.cancelled = true;
                return result;
            }
            Err(_) => result.errors += 1,
        }
    }

    // Этап 3: полный SHA-256 только для файлов, совпавших по размеру и префиксу.
    // Файлы не больше 64 КБ: быстрый хэш уже является полным.
    let mut big_groups: Vec<(u64, Vec<PathBuf>)> = Vec::new();
    for ((size, quick_hash), files) in by_quick {
        if files.len() < 2 {
            continue;
        }
        if size <= PREFIX_HASH_BYTES {
            result.groups.push(DuplicateGroup {
                size,
                hash: sha256_hex(&quick_hash),
                files,
            });
        } else {
            big_groups.push((size, files));
        }
    }
    let full_total: usize = big_groups.iter().map(|(_, files)| files.len()).sum();
    let mut full_done = 0usize;

    for (size, files) in big_groups {
        if result.cancelled {
            break;
        }
        let mut by_full: HashMap<[u8; 32], Vec<PathBuf>> = HashMap::new();
        for path in files {
            if cancel.load(Ordering::Relaxed) {
                result.cancelled = true;
                break;
            }
            full_done += 1;
            if full_done.is_multiple_of(4) || full_done == full_total {
                progress(crate::trf!(
                    "Полный SHA-256: {full_done} / {full_total} файлов"
                ));
            }
            match hash_file_full(&path, cancel) {
                Ok(Some(h)) => by_full.entry(h).or_default().push(path),
                Ok(None) => {
                    result.cancelled = true;
                    break;
                }
                Err(_) => result.errors += 1,
            }
        }
        for (h, fs) in by_full {
            if fs.len() >= 2 {
                result.groups.push(DuplicateGroup {
                    size,
                    hash: sha256_hex(&h),
                    files: fs,
                });
            }
        }
    }

    for group in &mut result.groups {
        group
            .files
            .sort_by_cached_key(|path| path.to_string_lossy().to_lowercase());
    }
    result.groups.sort_by(|a, b| {
        let wa = a
            .size
            .saturating_mul(a.files.len().saturating_sub(1) as u64);
        let wb = b
            .size
            .saturating_mul(b.files.len().saturating_sub(1) as u64);
        wb.cmp(&wa).then_with(|| b.size.cmp(&a.size))
    });

    result.total_found = result.groups.iter().map(|g| g.files.len()).sum();
    result.total_bytes = result
        .groups
        .iter()
        .map(|g| {
            g.size
                .saturating_mul(g.files.len().saturating_sub(1) as u64)
        })
        .sum();
    progress(crate::trf!(
        "Готово: групп дубликатов — {}, можно освободить {}",
        result.groups.len(),
        cleaner::format_bytes(result.total_bytes)
    ));
    result
}

/// Ищет самые большие файлы (топ `limit` по размеру, не меньше `min_size`).
pub fn scan_big_files(
    root: &Path,
    min_size: u64,
    limit: usize,
    cancel: &AtomicBool,
    mut progress: impl FnMut(String),
) -> ToolScanResult {
    let mut found: Vec<ToolItem> = Vec::new();
    let mut total_found = 0usize;
    let mut total_bytes = 0u64;
    let stats = scan_tree(
        root,
        cancel,
        |path, size| {
            if size > 0 && size >= min_size {
                total_found += 1;
                total_bytes = total_bytes.saturating_add(size);
                found.push(ToolItem {
                    path: path.to_path_buf(),
                    size,
                    note: String::new(),
                });
            }
        },
        |_| {},
        |files, dirs| {
            progress(crate::trf!(
                "Поиск больших файлов: просмотрено файлов — {files}, папок — {dirs}"
            ));
        },
    );

    found.sort_by_cached_key(|item| {
        (
            std::cmp::Reverse(item.size),
            item.path.to_string_lossy().to_lowercase(),
        )
    });
    found.truncate(limit);

    ToolScanResult {
        mode: ToolMode::BigFiles,
        folder: root.to_string_lossy().into_owned(),
        groups: Vec::new(),
        items: found,
        total_found,
        total_bytes,
        scanned_files: stats.files,
        scanned_dirs: stats.dirs,
        cancelled: stats.cancelled,
        errors: stats.errors,
    }
}

/// Ищет файлы нулевого размера.
pub fn scan_empty_files(
    root: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(String),
) -> ToolScanResult {
    let mut found: Vec<ToolItem> = Vec::new();
    let mut total_found = 0usize;
    let stats = scan_tree(
        root,
        cancel,
        |path, size| {
            if size == 0 {
                total_found += 1;
                if found.len() < MAX_EMPTY_ITEMS {
                    found.push(ToolItem {
                        path: path.to_path_buf(),
                        size: 0,
                        note: String::new(),
                    });
                }
            }
        },
        |_| {},
        |files, dirs| {
            progress(crate::trf!(
                "Поиск пустых файлов: просмотрено файлов — {files}, папок — {dirs}"
            ));
        },
    );

    found.sort_by_cached_key(|item| item.path.to_string_lossy().to_lowercase());

    ToolScanResult {
        mode: ToolMode::EmptyFiles,
        folder: root.to_string_lossy().into_owned(),
        groups: Vec::new(),
        items: found,
        total_found,
        total_bytes: 0,
        scanned_files: stats.files,
        scanned_dirs: stats.dirs,
        cancelled: stats.cancelled,
        errors: stats.errors,
    }
}

/// Ищет пустые папки (включая папки, содержащие только пустые вложенные папки).
/// Возвращает только самые верхние пустые папки, корень сканирования не трогает.
pub fn scan_empty_folders(
    root: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(String),
) -> ToolScanResult {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let stats = scan_tree(
        root,
        cancel,
        |_, _| {},
        |path| dirs.push(path.to_path_buf()),
        |files, scanned_dirs| {
            progress(crate::trf!(
                "Поиск пустых папок: просмотрено файлов — {files}, папок — {scanned_dirs}"
            ));
        },
    );

    let mut result = ToolScanResult {
        mode: ToolMode::EmptyFolders,
        folder: root.to_string_lossy().into_owned(),
        groups: Vec::new(),
        items: Vec::new(),
        total_found: 0,
        total_bytes: 0,
        scanned_files: stats.files,
        scanned_dirs: stats.dirs,
        cancelled: stats.cancelled,
        errors: stats.errors,
    };
    if result.cancelled {
        return result;
    }

    // Дети раньше родителей: папка пуста, если в ней нет ничего, кроме пустых подпапок.
    dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    let mut empty_set: HashSet<PathBuf> = HashSet::new();
    let mut all_empty: Vec<PathBuf> = Vec::new();
    for (idx, dir) in dirs.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            result.cancelled = true;
            break;
        }
        if idx % 128 == 0 {
            progress(crate::trf!(
                "Проверка папок на пустоту: {idx} / {}",
                dirs.len()
            ));
        }
        let read = match fs::read_dir(dir) {
            Ok(r) => r,
            Err(_) => {
                result.errors += 1;
                continue;
            }
        };
        let mut effectively_empty = true;
        for entry in read {
            match entry {
                Ok(ent) => {
                    let path = ent.path();
                    let is_dir = ent.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
                    if is_dir && !is_protected_path(&path) && empty_set.contains(&path) {
                        continue;
                    }
                    effectively_empty = false;
                    break;
                }
                Err(_) => {
                    result.errors += 1;
                    effectively_empty = false;
                    break;
                }
            }
        }
        if effectively_empty {
            empty_set.insert(dir.clone());
            all_empty.push(dir.clone());
        }
    }

    // Оставляем только верхние пустые папки (родитель не пустой).
    let mut top: Vec<PathBuf> = all_empty
        .into_iter()
        .filter(|p| p.parent().is_none_or(|parent| !empty_set.contains(parent)))
        .collect();
    top.sort_by_cached_key(|path| path.to_string_lossy().to_lowercase());
    result.total_found = top.len();
    result.items = top
        .into_iter()
        .take(MAX_EMPTY_FOLDER_ITEMS)
        .map(|path| ToolItem {
            path,
            size: 0,
            note: String::new(),
        })
        .collect();

    result
}

// ---------------------------------------------------------------------------
// Новые режимы (идеи из Kudu): старые загрузки, битые ярлыки, размеры папок
// ---------------------------------------------------------------------------

const MAX_OLD_ITEMS: usize = 1000;
const MAX_FOLDER_SIZE_ITEMS: usize = 500;

/// Ищет файлы старше `days` дней (по дате изменения), сортирует по размеру.
/// Идея из Kudu downloads-review: помогает разобрать старые загрузки.
pub fn scan_old_files(
    root: &Path,
    days: u32,
    cancel: &AtomicBool,
    mut progress: impl FnMut(String),
) -> ToolScanResult {
    let safe_days = days.max(1) as u64;
    let cutoff = std::time::SystemTime::now().checked_sub(std::time::Duration::from_secs(
        safe_days.saturating_mul(86_400),
    ));
    let mut found: Vec<ToolItem> = Vec::new();
    let mut total_found = 0usize;
    let mut total_bytes = 0u64;
    let stats = scan_tree(
        root,
        cancel,
        |path, size| {
            let Ok(md) = fs::metadata(path) else {
                return;
            };
            let Ok(modified) = md.modified() else {
                return;
            };
            let is_old = match cutoff {
                Some(cut) => modified <= cut,
                None => false,
            };
            if is_old {
                total_found += 1;
                total_bytes = total_bytes.saturating_add(size);
                if found.len() < MAX_OLD_ITEMS {
                    let modified_unix = modified
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    found.push(ToolItem {
                        path: path.to_path_buf(),
                        size,
                        note: crate::extras::format_unix_local(modified_unix),
                    });
                }
            }
        },
        |_| {},
        |files, dirs| {
            progress(crate::trf!(
                "Поиск старых файлов (старше {safe_days} дн.): просмотрено файлов — {files}, папок — {dirs}"
            ));
        },
    );

    found.sort_by_cached_key(|item| {
        (
            std::cmp::Reverse(item.size),
            item.path.to_string_lossy().to_lowercase(),
        )
    });

    ToolScanResult {
        mode: ToolMode::OldDownloads,
        folder: root.to_string_lossy().into_owned(),
        groups: Vec::new(),
        items: found,
        total_found,
        total_bytes,
        scanned_files: stats.files,
        scanned_dirs: stats.dirs,
        cancelled: stats.cancelled,
        errors: stats.errors,
    }
}

#[cfg(windows)]
fn run_hidden_powershell(script: &str) -> Result<(bool, String, String), String> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let full = format!(
        "$ErrorActionPreference = 'SilentlyContinue'; [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; {script}"
    );
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &full])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| crate::trf!("Не удалось запустить PowerShell: {e}"))?;
    Ok((
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
}

/// Ищет «битые» ярлыки `.lnk` на рабочем столе и в меню «Пуск» текущего пользователя.
/// Цели проверяются одним скрытым запуском PowerShell (WScript.Shell, только чтение).
pub fn scan_broken_shortcuts(
    cancel: &AtomicBool,
    mut progress: impl FnMut(String),
) -> ToolScanResult {
    let folder_label =
        crate::i18n::tr("Рабочий стол и меню «Пуск» (текущий пользователь)").to_string();
    let mut result = ToolScanResult {
        mode: ToolMode::BrokenShortcuts,
        folder: folder_label,
        groups: Vec::new(),
        items: Vec::new(),
        total_found: 0,
        total_bytes: 0,
        scanned_files: 0,
        scanned_dirs: 0,
        cancelled: false,
        errors: 0,
    };

    #[cfg(windows)]
    {
        if cancel.load(Ordering::Relaxed) {
            result.cancelled = true;
            return result;
        }
        progress(
            crate::i18n::tr("Проверка ярлыков на рабочем столе и в меню «Пуск»...").to_string(),
        );
        let script = r#"
$ws = New-Object -ComObject WScript.Shell;
$dirs = New-Object System.Collections.Generic.List[string];
if ($env:USERPROFILE) { $dirs.Add((Join-Path $env:USERPROFILE 'Desktop')) }
if ($env:OneDrive) { $dirs.Add((Join-Path $env:OneDrive 'Desktop')) }
if ($env:PUBLIC) { $dirs.Add((Join-Path $env:PUBLIC 'Desktop')) }
if ($env:APPDATA) { $dirs.Add((Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu')) }
if ($env:USERPROFILE) { $dirs.Add((Join-Path $env:USERPROFILE 'AppData\Roaming\Microsoft\Windows\Start Menu')) }
$seen = @{};
$total = 0;
foreach ($d in $dirs) {
  if ([string]::IsNullOrWhiteSpace($d)) { continue }
  if (-not (Test-Path -LiteralPath $d)) { continue }
  Get-ChildItem -LiteralPath $d -Recurse -File -Filter *.lnk -ErrorAction SilentlyContinue | ForEach-Object {
    $p = $_.FullName;
    $key = $p.ToLowerInvariant();
    if ($seen.ContainsKey($key)) { return }
    $seen[$key] = $true;
    $total++;
    try {
      $sc = $ws.CreateShortcut($p);
      $t = [string]$sc.TargetPath;
      if ([string]::IsNullOrWhiteSpace($t)) {
        [Console]::Out.WriteLine($p + "`tNO_TARGET`t");
      } elseif (-not (Test-Path -LiteralPath $t)) {
        [Console]::Out.WriteLine($p + "`tMISSING`t" + $t);
      }
    } catch {
      [Console]::Out.WriteLine($p + "`tERROR`t" + $_.Exception.Message);
    }
  }
}
[Console]::Error.WriteLine("SCANNED=" + $total);
"#;
        match run_hidden_powershell(script) {
            Ok((ok, stdout, stderr)) => {
                if !ok && stdout.trim().is_empty() {
                    result.errors += 1;
                }
                for line in stderr.lines() {
                    if let Some(rest) = line.trim().strip_prefix("SCANNED=") {
                        result.scanned_files = rest.trim().parse::<usize>().unwrap_or(0);
                    }
                }
                for line in stdout.lines() {
                    let line = line.trim_end_matches('\r');
                    if line.is_empty() {
                        continue;
                    }
                    let mut parts = line.splitn(3, '\t');
                    let Some(raw_path) = parts.next() else {
                        continue;
                    };
                    let kind = parts.next().unwrap_or("");
                    let detail = parts.next().unwrap_or("").trim();
                    let path = PathBuf::from(raw_path);
                    let is_lnk = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
                    if !is_lnk || !path.is_file() || is_protected_path(&path) {
                        continue;
                    }
                    let note = match kind {
                        "NO_TARGET" => crate::i18n::tr("не указана цель ярлыка").to_string(),
                        "MISSING" => crate::trf!("цель не найдена: {detail}"),
                        "ERROR" => {
                            result.errors += 1;
                            crate::trf!("ошибка чтения ярлыка: {detail}")
                        }
                        other => other.to_string(),
                    };
                    result.items.push(ToolItem {
                        path,
                        size: 0,
                        note,
                    });
                }
            }
            Err(_) => {
                result.errors += 1;
            }
        }
    }

    #[cfg(not(windows))]
    {
        let _ = progress;
        result.errors += 1;
    }

    result
        .items
        .sort_by_cached_key(|item| item.path.to_string_lossy().to_lowercase());
    result.total_found = result.items.len();
    result.total_bytes = 0;
    if cancel.load(Ordering::Relaxed) {
        result.cancelled = true;
    }
    result
}

/// Считает размеры верхнеуровневых папок внутри выбранного каталога (только чтение).
/// Идея из Kudu disk-analyzer: быстрый обзор «кто сколько занимает».
pub fn scan_folder_sizes(
    root: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(String),
) -> ToolScanResult {
    let mut result = ToolScanResult {
        mode: ToolMode::FolderSizes,
        folder: root.to_string_lossy().into_owned(),
        groups: Vec::new(),
        items: Vec::new(),
        total_found: 0,
        total_bytes: 0,
        scanned_files: 0,
        scanned_dirs: 0,
        cancelled: false,
        errors: 0,
    };
    let Ok(read) = fs::read_dir(root) else {
        result.errors += 1;
        return result;
    };
    let mut dirs: Vec<PathBuf> = read
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            if ft.is_dir() && !is_protected_path(&e.path()) {
                Some(e.path())
            } else {
                None
            }
        })
        .collect();
    dirs.sort_by_cached_key(|p| p.to_string_lossy().to_lowercase());
    let total_dirs = dirs.len();
    let mut all_items: Vec<ToolItem> = Vec::new();
    let mut total_bytes = 0u64;

    for (idx, dir) in dirs.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            result.cancelled = true;
            break;
        }
        progress(crate::trf!(
            "Подсчёт размеров папок: {} / {total_dirs} — {}",
            idx + 1,
            dir.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
        let mut size = 0u64;
        let mut files = 0usize;
        let mut subdirs = 0usize;
        let walker = WalkDir::new(dir)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| !is_protected_path(e.path()));
        for entry in walker {
            if cancel.load(Ordering::Relaxed) {
                result.cancelled = true;
                break;
            }
            let entry = match entry {
                Ok(e) => e,
                Err(_) => {
                    result.errors += 1;
                    continue;
                }
            };
            let ft = entry.file_type();
            if ft.is_dir() {
                subdirs += 1;
            } else if ft.is_file() {
                match entry.metadata() {
                    Ok(md) => {
                        files += 1;
                        size = size.saturating_add(md.len());
                    }
                    Err(_) => result.errors += 1,
                }
            }
            if (files + subdirs).is_multiple_of(512) && (files + subdirs) > 0 {
                progress(crate::trf!(
                    "Подсчёт размеров папок: {} / {total_dirs} — {} ({files} файлов)",
                    idx + 1,
                    dir.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                ));
            }
        }
        result.scanned_files += files;
        result.scanned_dirs += subdirs;
        result.total_found += 1;
        total_bytes = total_bytes.saturating_add(size);
        all_items.push(ToolItem {
            path: dir.clone(),
            size,
            note: crate::trf!("файлов: {files} • папок: {subdirs}"),
        });
        if result.cancelled {
            break;
        }
    }

    all_items.sort_by(|a, b| {
        b.size.cmp(&a.size).then_with(|| {
            a.path
                .to_string_lossy()
                .to_lowercase()
                .cmp(&b.path.to_string_lossy().to_lowercase())
        })
    });
    result.total_bytes = total_bytes;
    result.items = all_items.into_iter().take(MAX_FOLDER_SIZE_ITEMS).collect();
    result
}

// ---------------------------------------------------------------------------
// Безопасное перемещение в Корзину
// ---------------------------------------------------------------------------

/// Перемещает выбранные пути в Корзину Windows, проверяя защиту для каждого.
/// Никаких безвозвратных удалений: только `trash::delete`.
pub fn delete_to_recycle_bin(
    paths: &[PathBuf],
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize, &Path),
) -> ToolDeleteOutcome {
    let total = paths.len();
    let mut outcome = ToolDeleteOutcome {
        deleted: Vec::new(),
        failed: Vec::new(),
        bytes: 0,
        cancelled: false,
    };
    for (idx, path) in paths.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            outcome.cancelled = true;
            break;
        }
        progress(idx, total, path);
        if is_protected_path(path) {
            outcome.failed.push((
                path.clone(),
                crate::i18n::tr("защищённый системный путь — пропущено").to_string(),
            ));
            continue;
        }
        if !path.exists() {
            outcome.failed.push((
                path.clone(),
                crate::i18n::tr("файл уже отсутствует").to_string(),
            ));
            continue;
        }
        let size = if path.is_file() {
            fs::metadata(path).map(|m| m.len()).unwrap_or(0)
        } else {
            0
        };
        match trash::delete(path) {
            Ok(()) => {
                outcome.deleted.push(path.clone());
                outcome.bytes = outcome.bytes.saturating_add(size);
            }
            Err(e) => outcome.failed.push((
                path.clone(),
                crate::trf!("не удалось переместить в Корзину: {e}"),
            )),
        }
        progress(idx + 1, total, path);
    }
    outcome
}
