//! Windows WeChat 4.1+ Config.Cipher key scan.
//! Copied into the pinned weixin-cli tree by scripts/prepare_connectors.py.
//! Counts only are logged. Key bytes are never written to the log.

use anyhow::{bail, Result};
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use sha2::Sha512;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32First, Process32Next, PROCESSENTRY32, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Memory::{VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ};

use super::KeyEntry;

const PAGE_SZ: usize = 4096;
const KEY_SZ: usize = 32;
const SALT_SZ: usize = 16;
const CIPHER_NAME: &[u8] = b"com.Tencent.WCDB.Config.Cipher";
const XOR_MASK: [u8; 32] = [
    0xd2, 0xc7, 0x44, 0x24, 0x58, 0x02, 0x00, 0x00, 0x00, 0x48, 0x89, 0x44, 0x24, 0x50, 0x48,
    0x8b, 0x45, 0x00, 0x48, 0x84, 0x4c, 0x24, 0x48, 0x48, 0x89, 0x44, 0x25, 0x40, 0x48, 0x58,
    0x4c, 0x24,
];
const MAX_USER: u64 = 0x0000_8000_0000_0000;
const BLOB_MAX: u64 = 1024;
const MAX_REGION: usize = 500 * 1024 * 1024;
const CHUNK: usize = 2 * 1024 * 1024;
const BUDGET: Duration = Duration::from_secs(150);

struct DbPage {
    rel: String,
    salt: String,
    page1: Vec<u8>,
}

struct Region {
    base: usize,
    size: usize,
}

pub(crate) fn scan_config_cipher(db_dir: &Path) -> Result<Vec<KeyEntry>> {
    let dbs = collect_pages(db_dir);
    if dbs.is_empty() {
        return Ok(Vec::new());
    }
    let pids = weixin_pids();
    if pids.is_empty() {
        bail!("找不到 Weixin.exe 进程，请确认微信正在运行");
    }
    let mut remaining: HashSet<String> = dbs.iter().map(|db| db.salt.clone()).collect();
    let mut key_map: HashMap<String, String> = HashMap::new();
    let mut opened = 0usize;
    let mut denied = 0usize;
    let started = Instant::now();
    for pid in pids {
        if remaining.is_empty() || started.elapsed() > BUDGET {
            break;
        }
        let process = match unsafe { OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, false, pid) }
        {
            Ok(process) => process,
            Err(_) => {
                denied += 1;
                continue;
            }
        };
        opened += 1;
        let regions = enum_regions(process);
        let stats = scan_pid(process, &regions, &dbs, &mut key_map, &mut remaining, started);
        unsafe {
            let _ = CloseHandle(process);
        }
        eprintln!(
            "Config.Cipher pid={} nodes={} candidates={} matched={}",
            pid, stats.nodes, stats.candidates, stats.matched
        );
    }
    if opened == 0 {
        if denied > 0 {
            bail!("OpenProcess 失败，请以管理员权限运行");
        }
        bail!("找不到 Weixin.exe 进程，请确认微信正在运行");
    }
    let mut entries = Vec::new();
    for db in &dbs {
        if let Some(key) = key_map.get(&db.salt) {
            entries.push(KeyEntry {
                db_name: db.rel.clone(),
                enc_key: key.clone(),
                salt: db.salt.clone(),
            });
        }
    }
    Ok(entries)
}

pub(crate) fn weixin_pids() -> Vec<u32> {
    if let Some(ranked) = tasklist_pids() {
        if !ranked.is_empty() {
            return ranked.into_iter().map(|(pid, _)| pid).collect();
        }
    }
    toolhelp_pids()
}

struct ScanStats {
    nodes: usize,
    candidates: usize,
    matched: usize,
}

fn scan_pid(
    process: HANDLE,
    regions: &[Region],
    dbs: &[DbPage],
    key_map: &mut HashMap<String, String>,
    remaining: &mut HashSet<String>,
    started: Instant,
) -> ScanStats {
    let mut stats = ScanStats {
        nodes: 0,
        candidates: 0,
        matched: 0,
    };
    if remaining.is_empty() {
        return stats;
    }
    let needles = find_needles(process, regions, started);
    if needles.is_empty() || started.elapsed() > BUDGET {
        return stats;
    }
    let mut seen_candidates: HashSet<(String, Option<String>)> = HashSet::new();
    let len_pat = (CIPHER_NAME.len() as u64).to_le_bytes();
    let mut stop = false;
    for_each_chunk(process, regions, 16, started, |base, data| {
        if stop || remaining.is_empty() || started.elapsed() > BUDGET {
            stop = true;
            return false;
        }
        let mut pos = 0usize;
        while let Some(found) = find_from(&data[pos..], &len_pat) {
            let at = pos + found;
            pos = at + 1;
            if at < 8 {
                continue;
            }
            let ptr = u64::from_le_bytes(data[at - 8..at].try_into().unwrap());
            if !needles.contains(&ptr) {
                continue;
            }
            let qaddr = (base + at - 8) as u64;
            if qaddr < 0x10 {
                continue;
            }
            let Some(node) = read_mem(process, qaddr - 0x10, 0x50) else {
                continue;
            };
            if node.len() < 0x40 || u64_at(&node, 0x10) != ptr || u64_at(&node, 0x18) != CIPHER_NAME.len() as u64
            {
                continue;
            }
            let config_ptr = u64_at(&node, 0x28);
            if !(0x10000..MAX_USER).contains(&config_ptr) {
                continue;
            }
            stats.nodes += 1;
            let Some(obj) = read_mem(process, config_ptr + 0x88, 0x28) else {
                continue;
            };
            if obj.len() < 0x18 {
                continue;
            }
            let data_ptr = u64_at(&obj, 0x08);
            let data_len = u64_at(&obj, 0x10);
            if !(1..=BLOB_MAX).contains(&data_len) || !(0x10000..MAX_USER).contains(&data_ptr) {
                continue;
            }
            let Some(blob) = read_mem(process, data_ptr, data_len) else {
                continue;
            };
            if blob.len() as u64 != data_len {
                continue;
            }
            for (enc_key_hex, embedded_salt) in config_key_candidates(&blob) {
                let candidate = (enc_key_hex.clone(), embedded_salt.clone());
                if !seen_candidates.insert(candidate) {
                    continue;
                }
                stats.candidates += 1;
                let matched = verify_candidate(&enc_key_hex, embedded_salt.as_deref(), dbs, key_map, remaining);
                if matched > 0 {
                    stats.matched += matched;
                }
                if remaining.is_empty() {
                    stop = true;
                    return false;
                }
            }
        }
        true
    });
    stats
}

fn verify_candidate(
    enc_key_hex: &str,
    embedded_salt: Option<&str>,
    dbs: &[DbPage],
    key_map: &mut HashMap<String, String>,
    remaining: &mut HashSet<String>,
) -> usize {
    if remaining.is_empty() {
        return 0;
    }
    let Some(enc_key) = decode_hex(enc_key_hex) else {
        return 0;
    };
    if !probable_key(&enc_key) {
        return 0;
    }
    let targets: Vec<String> = match embedded_salt {
        Some(salt) if remaining.contains(salt) => vec![salt.to_string()],
        _ => remaining.iter().cloned().collect(),
    };
    let mut matched = 0usize;
    for salt in targets {
        if !remaining.contains(&salt) {
            continue;
        }
        for db in dbs {
            if db.salt == salt && verify_enc_key(&enc_key, &db.page1) {
                key_map.insert(salt.clone(), enc_key_hex.to_string());
                remaining.remove(&salt);
                matched += 1;
                break;
            }
        }
    }
    matched
}

fn verify_enc_key(enc_key: &[u8], page1: &[u8]) -> bool {
    if enc_key.len() != KEY_SZ || page1.len() < PAGE_SZ {
        return false;
    }
    let salt = &page1[..SALT_SZ];
    let mut mac_salt = [0u8; SALT_SZ];
    for (index, byte) in salt.iter().enumerate() {
        mac_salt[index] = byte ^ 0x3a;
    }
    let mut mac_key = [0u8; KEY_SZ];
    pbkdf2_hmac::<Sha512>(enc_key, &mac_salt, 2, &mut mac_key);
    let hmac_data = &page1[SALT_SZ..PAGE_SZ - 80 + 16];
    let stored = &page1[PAGE_SZ - 64..PAGE_SZ];
    let Ok(mut mac) = Hmac::<Sha512>::new_from_slice(&mac_key) else {
        return false;
    };
    mac.update(hmac_data);
    mac.update(&1u32.to_le_bytes());
    mac.verify_slice(stored).is_ok()
}

fn probable_key(data: &[u8]) -> bool {
    data.len() == KEY_SZ
        && data.iter().collect::<HashSet<_>>().len() >= 15
        && data.iter().any(|byte| *byte != 0)
        && data.iter().any(|byte| *byte != 0xff)
}

fn config_key_candidates(blob: &[u8]) -> Vec<(String, Option<String>)> {
    if blob.is_empty() || blob.len() > BLOB_MAX as usize {
        return Vec::new();
    }
    let decoded = xor_repeat(blob, &XOR_MASK);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for run in hex_runs(&decoded) {
        for start in key_starts(run.len()) {
            if start + 64 > run.len() {
                continue;
            }
            let enc_key_hex = run[start..start + 64].to_ascii_lowercase();
            let Some(enc_key) = decode_hex(&enc_key_hex) else {
                continue;
            };
            if !probable_key(&enc_key) {
                continue;
            }
            let embedded = (start + 96 <= run.len()).then(|| run[start + 64..start + 96].to_ascii_lowercase());
            let item = (enc_key_hex, embedded);
            if seen.insert(item.clone()) {
                out.push(item);
            }
        }
    }
    out
}

fn key_starts(run_len: usize) -> Vec<usize> {
    let mut starts = vec![0usize];
    if run_len > 96 {
        let mut offset = 0usize;
        while offset < run_len.saturating_sub(63) {
            if offset != 0 {
                starts.push(offset);
            }
            offset += 32;
        }
        starts.push(run_len - 64);
    }
    starts.sort_unstable();
    starts.dedup();
    starts
}

fn hex_runs(decoded: &[u8]) -> Vec<String> {
    let mut runs = Vec::new();
    let mut index = 0usize;
    while index + 3 < decoded.len() {
        let marker = decoded[index] == b'x' || decoded[index] == b'X';
        if !marker || decoded[index + 1] != b'\'' {
            index += 1;
            continue;
        }
        let mut end = index + 2;
        while end < decoded.len() && decoded[end].is_ascii_hexdigit() {
            end += 1;
        }
        let count = end - (index + 2);
        if (64..=192).contains(&count) && end < decoded.len() && decoded[end] == b'\'' {
            if let Ok(text) = std::str::from_utf8(&decoded[index + 2..end]) {
                runs.push(text.to_string());
            }
            index = end + 1;
        } else {
            index += 1;
        }
    }
    runs
}

fn xor_repeat(data: &[u8], mask: &[u8]) -> Vec<u8> {
    data.iter()
        .enumerate()
        .map(|(index, byte)| byte ^ mask[index % mask.len()])
        .collect()
}

fn find_needles(process: HANDLE, regions: &[Region], started: Instant) -> HashSet<u64> {
    let mut addresses = HashSet::new();
    for_each_chunk(process, regions, CIPHER_NAME.len().saturating_sub(1), started, |base, data| {
        if started.elapsed() > BUDGET {
            return false;
        }
        let mut pos = 0usize;
        while let Some(found) = find_from(&data[pos..], CIPHER_NAME) {
            let at = pos + found;
            addresses.insert((base + at) as u64);
            pos = at + 1;
        }
        true
    });
    addresses
}

fn for_each_chunk(
    process: HANDLE,
    regions: &[Region],
    overlap: usize,
    started: Instant,
    mut visit: impl FnMut(usize, &[u8]) -> bool,
) {
    for region in regions {
        if started.elapsed() > BUDGET {
            return;
        }
        let mut offset = 0usize;
        let mut tail = Vec::new();
        let mut tail_base = region.base;
        while offset < region.size {
            if started.elapsed() > BUDGET {
                return;
            }
            let current = (region.size - offset).min(CHUNK);
            let chunk = read_mem(process, (region.base + offset) as u64, current as u64).unwrap_or_default();
            let data_base = if tail.is_empty() { region.base + offset } else { tail_base };
            let mut data = Vec::with_capacity(tail.len() + chunk.len());
            data.extend_from_slice(&tail);
            data.extend_from_slice(&chunk);
            if data.is_empty() {
                tail.clear();
                tail_base = region.base + offset + current;
            } else if !visit(data_base, &data) {
                return;
            } else if overlap > 0 && data.len() > overlap {
                let start = data.len() - overlap;
                tail_base = data_base + start;
                tail = data[start..].to_vec();
            } else {
                tail.clear();
                tail_base = region.base + offset + current;
            }
            offset += current;
        }
    }
}

fn enum_regions(process: HANDLE) -> Vec<Region> {
    let mut regions = Vec::new();
    let mut addr = 0usize;
    loop {
        if addr >= 0x7FFF_FFFF_FFFF {
            break;
        }
        let mut info = MEMORY_BASIC_INFORMATION::default();
        let read = unsafe {
            VirtualQueryEx(
                process,
                Some(addr as *const _),
                &mut info,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if read == 0 {
            break;
        }
        let base = info.BaseAddress as usize;
        let size = info.RegionSize;
        if size == 0 {
            break;
        }
        if info.State == MEM_COMMIT && is_readable(info.Protect.0) && size < MAX_REGION {
            regions.push(Region { base, size });
        }
        let next = base.saturating_add(size);
        if next <= addr {
            break;
        }
        addr = next;
    }
    regions
}

fn is_readable(protect: u32) -> bool {
    const GUARD: u32 = 0x100;
    const NOCACHE: u32 = 0x200;
    const WRITECOMBINE: u32 = 0x400;
    if protect & GUARD != 0 {
        return false;
    }
    let base = protect & !(NOCACHE | WRITECOMBINE);
    matches!(base, 0x02 | 0x04 | 0x08 | 0x10 | 0x20 | 0x40 | 0x80)
}

fn read_mem(process: HANDLE, addr: u64, size: u64) -> Option<Vec<u8>> {
    if size == 0 || size > MAX_REGION as u64 {
        return None;
    }
    let addr = usize::try_from(addr).ok()?;
    let size = usize::try_from(size).ok()?;
    let mut buf = vec![0u8; size];
    let mut read = 0usize;
    let ok = unsafe {
        ReadProcessMemory(
            process,
            addr as *const _,
            buf.as_mut_ptr() as *mut _,
            size,
            Some(&mut read),
        )
        .is_ok()
    };
    if !ok || read == 0 {
        return None;
    }
    buf.truncate(read);
    Some(buf)
}

fn collect_pages(db_dir: &Path) -> Vec<DbPage> {
    let mut pages = Vec::new();
    collect_pages_at(db_dir, db_dir, &mut pages);
    pages
}

fn collect_pages_at(base: &Path, dir: &Path, out: &mut Vec<DbPage>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_pages_at(base, &path, out);
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("db") {
            continue;
        }
        let Ok(mut file) = std::fs::File::open(&path) else {
            continue;
        };
        use std::io::Read;
        let mut page1 = [0u8; PAGE_SZ];
        if file.read_exact(&mut page1).is_err() || page1.starts_with(b"SQLite format 3") {
            continue;
        }
        let Ok(rel) = path.strip_prefix(base) else {
            continue;
        };
        out.push(DbPage {
            rel: rel.to_string_lossy().replace('\\', "/"),
            salt: hex_encode(&page1[..SALT_SZ]),
            page1: page1.to_vec(),
        });
    }
}

fn tasklist_pids() -> Option<Vec<(u32, u64)>> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq Weixin.exe", "/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut rows = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('"') {
            continue;
        }
        let parts: Vec<&str> = line.trim_matches('"').split("\",\"").collect();
        if parts.len() < 5 || !parts[0].eq_ignore_ascii_case("Weixin.exe") {
            continue;
        }
        let Ok(pid) = parts[1].parse::<u32>() else {
            continue;
        };
        let digits: String = parts[4].chars().filter(|c| c.is_ascii_digit()).collect();
        let memory = digits.parse::<u64>().unwrap_or(0);
        rows.push((pid, memory));
    }
    rows.sort_by(|left, right| right.1.cmp(&left.1));
    Some(rows)
}

fn toolhelp_pids() -> Vec<u32> {
    let mut pids = Vec::new();
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return pids;
    };
    let mut entry = PROCESSENTRY32 {
        dwSize: std::mem::size_of::<PROCESSENTRY32>() as u32,
        ..Default::default()
    };
    unsafe {
        if Process32First(snap, &mut entry).is_ok() {
            loop {
                let name = std::ffi::CStr::from_ptr(entry.szExeFile.as_ptr() as *const i8).to_string_lossy();
                if name.eq_ignore_ascii_case("Weixin.exe") {
                    pids.push(entry.th32ProcessID);
                }
                if Process32Next(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    pids
}

fn find_from(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    let last = haystack.len() - needle.len();
    let first = needle[0];
    let mut index = 0usize;
    while index <= last {
        if haystack[index] == first && &haystack[index..index + needle.len()] == needle {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn u64_at(data: &[u8], offset: usize) -> u64 {
    let Some(bytes) = data.get(offset..offset + 8) else {
        return 0;
    };
    u64::from_le_bytes(bytes.try_into().unwrap())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(text.len() / 2);
    let mut index = 0usize;
    while index < bytes.len() {
        let hi = from_hex(bytes[index])?;
        let lo = from_hex(bytes[index + 1])?;
        out.push((hi << 4) | lo);
        index += 2;
    }
    Some(out)
}

fn from_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_key() -> Vec<u8> {
        (0u8..32).map(|byte| byte.wrapping_mul(17).wrapping_add(3)).collect()
    }

    fn signed_page(enc_key: &[u8], salt: &[u8]) -> Vec<u8> {
        let mut page = vec![0x5au8; PAGE_SZ];
        page[..SALT_SZ].copy_from_slice(salt);
        let mut mac_salt = [0u8; SALT_SZ];
        for (index, byte) in salt.iter().enumerate() {
            mac_salt[index] = byte ^ 0x3a;
        }
        let mut mac_key = [0u8; KEY_SZ];
        pbkdf2_hmac::<Sha512>(enc_key, &mac_salt, 2, &mut mac_key);
        let mut mac = Hmac::<Sha512>::new_from_slice(&mac_key).unwrap();
        mac.update(&page[SALT_SZ..PAGE_SZ - 80 + 16]);
        mac.update(&1u32.to_le_bytes());
        page[PAGE_SZ - 64..PAGE_SZ].copy_from_slice(&mac.finalize().into_bytes());
        page
    }

    #[test]
    fn cipher_name_length_is_the_runtime_string() {
        assert_eq!(CIPHER_NAME.len(), 30);
        assert_eq!(key_starts(64), vec![0]);
        assert_eq!(key_starts(96), vec![0]);
        assert_eq!(key_starts(128), vec![0, 32, 64]);
    }

    #[test]
    fn hmac_accepts_the_signing_key_and_rejects_a_different_key() {
        let key = sample_key();
        let salt = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01];
        let page = signed_page(&key, &salt);
        assert!(verify_enc_key(&key, &page));
        let mut other = key.clone();
        other[0] ^= 0x01;
        assert!(!verify_enc_key(&other, &page));
        assert!(!verify_enc_key(&key, &page[..PAGE_SZ - 1]));
        assert!(!probable_key(&[0u8; 32]));
        assert!(!probable_key(&[0xffu8; 32]));
    }

    #[test]
    fn xor_blob_round_trips_a_key_and_its_embedded_salt() {
        let key = hex_encode(&sample_key());
        let salt = "00112233445566778899aabbccddeeff";
        let literal = format!("x'{key}{salt}'");
        let blob = xor_repeat(literal.as_bytes(), &XOR_MASK);
        let found = config_key_candidates(&blob);
        assert_eq!(found, vec![(key, Some(salt.to_string()))]);
        assert!(config_key_candidates(&[0u8; 4]).is_empty());
    }
}
