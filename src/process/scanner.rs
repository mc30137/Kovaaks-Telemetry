use crate::process::attach::ProcessHandle;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct GlobalAddresses {
    pub base_address: u64,
    pub gworld_rva: u64,
    pub gnames_rva: u64,
    pub guobject_objects_rva: u64,
    pub gworld_addr: u64,
    pub gnames_addr: u64,
    pub guobject_objects_addr: u64,
}

/// 远端进程 PE 头构建指纹（用于校验 `offsets_cache.json` 是否与当前运行的二进制版本一致）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeBuildFingerprint {
    /// COFF File Header `TimeDateStamp` (`e_lfanew + 0x08`)
    pub timestamp: u32,
    /// Optional Header `SizeOfImage` (`e_lfanew + 0x18 + 0x38 = e_lfanew + 0x50`)
    pub image_size: u32,
}

impl PeBuildFingerprint {
    pub fn is_valid(&self) -> bool {
        self.timestamp != 0 && self.image_size != 0
    }
}

/// 从远端进程主模块基址只读提取 PE 构建指纹 `(TimeDateStamp, SizeOfImage)`。
pub fn read_pe_fingerprint(proc: &ProcessHandle) -> Option<PeBuildFingerprint> {
    let mut header = [0u8; 0x1000];
    if !proc.read_bytes(proc.base_address, &mut header) {
        return None;
    }
    if &header[0..2] != b"MZ" {
        return None;
    }
    let e_lfanew = u32::from_le_bytes(header[0x3C..0x40].try_into().ok()?) as usize;
    if e_lfanew.saturating_add(0x58) > header.len() || &header[e_lfanew..e_lfanew + 4] != b"PE\0\0"
    {
        return None;
    }
    let timestamp = u32::from_le_bytes(header[e_lfanew + 8..e_lfanew + 12].try_into().ok()?);
    // OptionalHeader 起始于 e_lfanew + 24 (0x18)，SizeOfImage 位于 OptionalHeader + 56 (0x38) => e_lfanew + 0x50
    let image_size =
        u32::from_le_bytes(header[e_lfanew + 0x50..e_lfanew + 0x54].try_into().ok()?);
    if timestamp == 0 || image_size == 0 {
        return None;
    }
    Some(PeBuildFingerprint {
        timestamp,
        image_size,
    })
}

/// Locate `.text` section in remote PE header and scan AOB patterns for GWorld, GNames, GUObjectArray.
pub fn scan_ue4_globals(proc: &ProcessHandle) -> Result<GlobalAddresses, String> {
    let max_fallback = proc
        .module_size
        .saturating_sub(0x1000)
        .clamp(0x10000, 0x3C00000);
    let (text_rva, text_size) = find_text_section(proc).unwrap_or((0x1000, max_fallback));
    let mut text_buf = vec![0u8; text_size];

    // Read .text in 4MB chunks to handle page boundaries gracefully and track read success
    const CHUNK_SIZE: usize = 4 * 1024 * 1024;
    let mut offset = 0usize;
    let mut total_chunks = 0usize;
    let mut ok_chunks = 0usize;
    while offset < text_size {
        let len = (text_size - offset).min(CHUNK_SIZE);
        let addr = proc.base_address + text_rva as u64 + offset as u64;
        total_chunks += 1;
        if proc.read_bytes(addr, &mut text_buf[offset..offset + len]) {
            ok_chunks += 1;
        }
        offset += len;
    }

    if ok_chunks == 0 {
        return Err(format!(
            "Failed to read remote .text section (0/{} chunks readable at 0x{:X}+0x{:X}); memory read may be blocked by security software",
            total_chunks, proc.base_address, text_rva
        ));
    }

    let bound = proc.module_size.max(text_rva.saturating_add(text_size));

    // 1. GNames (FNamePool)
    // Primary: 48 8D 0D ?? ?? ?? ?? E8 ?? ?? ?? ?? C6 05 ?? ?? ?? ?? 01 0F 10 03 4C 8D
    // Secondary: 48 8D 0D ?? ?? ?? ?? E8 ?? ?? ?? ?? 4C 8B C0 C6 05 ?? ?? ?? ?? 01 48 8B 44 24 30 48 C1 E8 20
    let gnames_rva = scan_rip_relative(
        &text_buf,
        text_rva,
        bound,
        "48 8D 0D ?? ?? ?? ?? E8 ?? ?? ?? ?? C6 05 ?? ?? ?? ?? 01 0F 10 03 4C 8D",
        3,
        7,
    )
    .or_else(|| {
        scan_rip_relative(
            &text_buf,
            text_rva,
            bound,
            "48 8D 0D ?? ?? ?? ?? E8 ?? ?? ?? ?? 4C 8B C0 C6 05 ?? ?? ?? ?? 01 48 8B 44 24 30 48 C1 E8 20",
            3,
            7,
        )
    })
    .ok_or_else(|| {
        format!(
            "AOB pattern miss: GNames (FNamePool) not found in .text ({}/{} chunks read)",
            ok_chunks, total_chunks
        )
    })?;

    // 2. GUObjectArray.ObjObjects (FChunkedFixedUObjectArray)
    // Pattern: 48 8B 05 ?? ?? ?? ?? 48 8B 0C C8 48 8D 04 D1
    let guobject_objects_rva = scan_rip_relative(
        &text_buf,
        text_rva,
        bound,
        "48 8B 05 ?? ?? ?? ?? 48 8B 0C C8 48 8D 04 D1",
        3,
        7,
    )
    .ok_or_else(|| {
        format!(
            "AOB pattern miss: GUObjectArray.ObjObjects not found in .text ({}/{} chunks read)",
            ok_chunks, total_chunks
        )
    })?;

    // 3. GWorld (UWorld*)
    // Primary: 48 8B 1D ?? ?? ?? ?? 48 85 DB 74 ?? 41 B0 01
    // Secondary: 48 8B 05 ?? ?? ?? ?? 48 85 C0 74 ?? 48 8B 80
    let gworld_rva = scan_rip_relative(
        &text_buf,
        text_rva,
        bound,
        "48 8B 1D ?? ?? ?? ?? 48 85 DB 74 ?? 41 B0 01",
        3,
        7,
    )
    .or_else(|| {
        scan_rip_relative(
            &text_buf,
            text_rva,
            bound,
            "48 8B 05 ?? ?? ?? ?? 48 85 C0 74 ?? 48 8B 80",
            3,
            7,
        )
    })
    .ok_or_else(|| {
        format!(
            "AOB pattern miss: GWorld not found in .text ({}/{} chunks read)",
            ok_chunks, total_chunks
        )
    })?;

    let gworld_addr = proc.base_address + gworld_rva;
    let gnames_addr = proc.base_address + gnames_rva;
    let guobject_objects_addr = proc.base_address + guobject_objects_rva;

    // R5: 基础解引用合法性校验（防止误命中指向不可读区或垃圾数据）
    let current_block: u32 = proc
        .read_val(gnames_addr + 0x08)
        .ok_or_else(|| format!("GNames address 0x{:X} is unreadable", gnames_addr))?;
    if current_block > 8192 {
        return Err(format!(
            "GNames validation failed: CurrentBlock={} exceeds 8192 at 0x{:X}",
            current_block, gnames_addr
        ));
    }

    Ok(GlobalAddresses {
        base_address: proc.base_address,
        gworld_rva,
        gnames_rva,
        guobject_objects_rva,
        gworld_addr,
        gnames_addr,
        guobject_objects_addr,
    })
}

/// Offline static PE verification: scan `.text` section of `FPSAimTrainer-Win64-Shipping.exe` on disk.
pub fn scan_pe_file_globals(exe_path: &std::path::Path) -> Result<GlobalAddresses, String> {
    let file_bytes = std::fs::read(exe_path).map_err(|e| e.to_string())?;
    if file_bytes.len() < 0x1000 || &file_bytes[0..2] != b"MZ" {
        return Err("Invalid PE file".to_string());
    }
    let e_lfanew = u32::from_le_bytes(file_bytes[0x3C..0x40].try_into().unwrap()) as usize;
    if e_lfanew.saturating_add(24) > file_bytes.len() {
        return Err("Invalid PE header offset (e_lfanew out of bounds)".to_string());
    }
    let num_sections =
        u16::from_le_bytes(file_bytes[e_lfanew + 6..e_lfanew + 8].try_into().unwrap()) as usize;
    let size_of_opt_header =
        u16::from_le_bytes(file_bytes[e_lfanew + 20..e_lfanew + 22].try_into().unwrap()) as usize;
    let sec_table_off = e_lfanew
        .saturating_add(24)
        .saturating_add(size_of_opt_header);

    let mut text_rva = 0x1000usize;
    let mut text_raw_ptr = 0x400usize;
    let mut text_raw_size = 0usize;

    for i in 0..num_sections {
        let off = sec_table_off.saturating_add(i.saturating_mul(40));
        if off.saturating_add(40) > file_bytes.len() {
            return Err("Invalid PE section table (truncated file)".to_string());
        }
        if &file_bytes[off..off + 5] == b".text" {
            text_rva = u32::from_le_bytes(file_bytes[off + 12..off + 16].try_into().unwrap()) as usize;
            text_raw_size =
                u32::from_le_bytes(file_bytes[off + 16..off + 20].try_into().unwrap()) as usize;
            text_raw_ptr =
                u32::from_le_bytes(file_bytes[off + 20..off + 24].try_into().unwrap()) as usize;
            break;
        }
    }

    if text_raw_ptr >= file_bytes.len() || text_raw_size == 0 {
        return Err("Invalid PE .text section bounds".to_string());
    }
    let text_end = text_raw_ptr
        .saturating_add(text_raw_size)
        .min(file_bytes.len());
    let text_buf = &file_bytes[text_raw_ptr..text_end];

    let gnames_rva = scan_rip_relative(
        text_buf,
        text_rva,
        0,
        "48 8D 0D ?? ?? ?? ?? E8 ?? ?? ?? ?? C6 05 ?? ?? ?? ?? 01 0F 10 03 4C 8D",
        3,
        7,
    )
    .ok_or_else(|| "Offline AOB scan: GNames not found".to_string())?;

    let guobject_objects_rva = scan_rip_relative(
        text_buf,
        text_rva,
        0,
        "48 8B 05 ?? ?? ?? ?? 48 8B 0C C8 48 8D 04 D1",
        3,
        7,
    )
    .ok_or_else(|| "Offline AOB scan: GUObjectArray not found".to_string())?;

    let gworld_rva = scan_rip_relative(
        text_buf,
        text_rva,
        0,
        "48 8B 1D ?? ?? ?? ?? 48 85 DB 74 ?? 41 B0 01",
        3,
        7,
    )
    .ok_or_else(|| "Offline AOB scan: GWorld not found".to_string())?;

    Ok(GlobalAddresses {
        base_address: 0x140000000,
        gworld_rva,
        gnames_rva,
        guobject_objects_rva,
        gworld_addr: 0x140000000 + gworld_rva,
        gnames_addr: 0x140000000 + gnames_rva,
        guobject_objects_addr: 0x140000000 + guobject_objects_rva,
    })
}

fn find_text_section(proc: &ProcessHandle) -> Option<(usize, usize)> {
    // 读取完整 4KB 首页面，覆盖全部节表项
    let mut header = [0u8; 0x1000];
    if !proc.read_bytes(proc.base_address, &mut header) {
        return None;
    }
    if &header[0..2] != b"MZ" {
        return None;
    }
    let e_lfanew = u32::from_le_bytes(header[0x3C..0x40].try_into().ok()?) as usize;
    if e_lfanew.saturating_add(0x18) >= header.len() || &header[e_lfanew..e_lfanew + 4] != b"PE\0\0"
    {
        return None;
    }
    let num_sections =
        u16::from_le_bytes(header[e_lfanew + 6..e_lfanew + 8].try_into().ok()?) as usize;
    let size_of_opt_header =
        u16::from_le_bytes(header[e_lfanew + 20..e_lfanew + 22].try_into().ok()?) as usize;
    let sec_table_off = e_lfanew
        .saturating_add(24)
        .saturating_add(size_of_opt_header);

    for i in 0..num_sections {
        let off = sec_table_off.saturating_add(i.saturating_mul(40));
        if off.saturating_add(40) > header.len() {
            break;
        }
        let name = &header[off..off + 8];
        if name.starts_with(b".text") {
            let virtual_size =
                u32::from_le_bytes(header[off + 8..off + 12].try_into().ok()?) as usize;
            let virtual_addr =
                u32::from_le_bytes(header[off + 12..off + 16].try_into().ok()?) as usize;
            if virtual_addr > 0 && virtual_size > 0 {
                let capped_size = if proc.module_size > virtual_addr {
                    virtual_size.min(proc.module_size - virtual_addr)
                } else {
                    virtual_size
                };
                return Some((virtual_addr, capped_size));
            }
        }
    }
    None
}

fn parse_pattern(pat: &str) -> Vec<Option<u8>> {
    pat.split_whitespace()
        .map(|tok| {
            if tok == "??" || tok == "?" {
                None
            } else {
                u8::from_str_radix(tok, 16).ok()
            }
        })
        .collect()
}

fn scan_rip_relative(
    buf: &[u8],
    section_rva: usize,
    max_module_rva: usize,
    pattern_str: &str,
    disp_offset: usize,
    instr_len: usize,
) -> Option<u64> {
    let pattern = parse_pattern(pattern_str);
    if pattern.is_empty() || buf.len() < pattern.len() {
        return None;
    }
    let first_byte = pattern[0];
    let max_pos = buf.len() - pattern.len();
    let mut i = 0usize;

    while i <= max_pos {
        if let Some(fb) = first_byte {
            if buf[i] != fb {
                i += 1;
                continue;
            }
        }
        let mut matched = true;
        for (j, &p) in pattern.iter().enumerate().skip(1) {
            if let Some(b) = p {
                if buf[i + j] != b {
                    matched = false;
                    break;
                }
            }
        }
        if matched {
            let disp_bytes: [u8; 4] = buf[i + disp_offset..i + disp_offset + 4].try_into().ok()?;
            let disp = i32::from_le_bytes(disp_bytes) as i64;
            let instr_rva = (section_rva + i) as i64;
            let target_rva = instr_rva + (instr_len as i64) + disp;
            if target_rva > 0 && (max_module_rva == 0 || (target_rva as usize) < max_module_rva) {
                return Some(target_rva as u64);
            }
        }
        i += 1;
    }
    None
}
