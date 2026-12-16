//! Windows x86_64 零依赖 PE/COFF 图标资源编译器（`build.rs`）。
//!
//! 在不向 `Cargo.toml` / `Cargo.lock` 引入任何第三方构建依赖、也不依赖外部 `windres.exe`
//! 的前提下，直接读取 `assets/app_icon.ico` 并在 `OUT_DIR` 生成标准的 `pe-x86-64`
//! COFF 目标文件（包含 `.rsrc` 节的 `RT_ICON` 与 `RT_GROUP_ICON` 资源目录树及
//! `IMAGE_REL_AMD64_ADDR32NB` 重定位表），随后通过 `cargo:rustc-link-arg-bin=kovaaks-telemetry`
//! 交由 GNU `ld` 链接进主程序 `.exe`，使 Windows 资源管理器、桌面快捷方式与任务管理器显示应用图标。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=assets/app_icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if target_os != "windows" || target_arch != "x86_64" {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ico_path = manifest_dir.join("assets").join("app_icon.ico");
    let ico_bytes = fs::read(&ico_path).expect("读取 assets/app_icon.ico 失败");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let obj_path = out_dir.join("app_icon_res.o");
    let coff_bytes = build_pe64_icon_coff_object(&ico_bytes);
    fs::write(&obj_path, coff_bytes).expect("写入 app_icon_res.o 失败");

    println!(
        "cargo:rustc-link-arg-bin=kovaaks-telemetry={}",
        normalize_linker_path(&obj_path)
    );
}

fn normalize_linker_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

#[inline]
fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

#[inline]
fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

#[inline]
fn pad8(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(8) {
        buf.push(0);
    }
}

struct IcoFrame<'a> {
    id: u16,
    width: u8,
    height: u8,
    color_count: u8,
    reserved: u8,
    planes: u16,
    bit_count: u16,
    data: &'a [u8],
}

fn build_pe64_icon_coff_object(ico: &[u8]) -> Vec<u8> {
    assert!(ico.len() >= 6, "app_icon.ico 文件头过短");
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let ico_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    assert!(
        reserved == 0 && ico_type == 1 && count > 0 && ico.len() >= 6 + count * 16,
        "app_icon.ico 不是合法的 Windows ICO 格式"
    );

    let mut frames = Vec::with_capacity(count);
    for i in 0..count {
        let b = 6 + i * 16;
        let width = ico[b];
        let height = ico[b + 1];
        let color_count = ico[b + 2];
        let res = ico[b + 3];
        let planes = u16::from_le_bytes([ico[b + 4], ico[b + 5]]);
        let bit_count = u16::from_le_bytes([ico[b + 6], ico[b + 7]]);
        let size = u32::from_le_bytes([ico[b + 8], ico[b + 9], ico[b + 10], ico[b + 11]]) as usize;
        let offset =
            u32::from_le_bytes([ico[b + 12], ico[b + 13], ico[b + 14], ico[b + 15]]) as usize;
        assert!(
            offset + size <= ico.len(),
            "app_icon.ico 第 {} 帧数据越界",
            i
        );
        frames.push(IcoFrame {
            id: (i + 1) as u16,
            width,
            height,
            color_count,
            reserved: res,
            planes,
            bit_count,
            data: &ico[offset..offset + size],
        });
    }

    // 构造 RT_GROUP_ICON (GRPICONDIR + count * GRPICONDIRENTRY)
    let mut grp = Vec::with_capacity(6 + count * 14);
    push_u16(&mut grp, 0);
    push_u16(&mut grp, 1);
    push_u16(&mut grp, count as u16);
    for f in &frames {
        grp.push(f.width);
        grp.push(f.height);
        grp.push(f.color_count);
        grp.push(f.reserved);
        push_u16(&mut grp, f.planes);
        push_u16(&mut grp, f.bit_count);
        push_u32(&mut grp, f.data.len() as u32);
        push_u16(&mut grp, f.id);
    }

    // 计算 .rsrc 各级目录偏移
    let off_type3_dir: u32 = 32;
    let off_type14_dir: u32 = off_type3_dir + 16 + (count as u32) * 8;
    let off_lang_dirs: u32 = off_type14_dir + 24;
    let total_leaves = count + 1;
    let off_data_entries: u32 = off_lang_dirs + (total_leaves as u32) * 24;
    let off_payloads: u32 = off_data_entries + (total_leaves as u32) * 16;

    let mut rsrc = Vec::new();

    // 1. 根目录：2 项（RT_ICON = 3, RT_GROUP_ICON = 14）
    for _ in 0..3 {
        push_u32(&mut rsrc, 0);
    }
    push_u16(&mut rsrc, 0);
    push_u16(&mut rsrc, 2);
    push_u32(&mut rsrc, 3);
    push_u32(&mut rsrc, 0x8000_0000 | off_type3_dir);
    push_u32(&mut rsrc, 14);
    push_u32(&mut rsrc, 0x8000_0000 | off_type14_dir);

    // 2. RT_ICON 子目录（ID 1..=count）
    for _ in 0..3 {
        push_u32(&mut rsrc, 0);
    }
    push_u16(&mut rsrc, 0);
    push_u16(&mut rsrc, count as u16);
    for i in 0..count {
        let lang_off = off_lang_dirs + (i as u32) * 24;
        push_u32(&mut rsrc, (i + 1) as u32);
        push_u32(&mut rsrc, 0x8000_0000 | lang_off);
    }

    // 3. RT_GROUP_ICON 子目录（ID 1）
    for _ in 0..3 {
        push_u32(&mut rsrc, 0);
    }
    push_u16(&mut rsrc, 0);
    push_u16(&mut rsrc, 1);
    let grp_lang_off = off_lang_dirs + (count as u32) * 24;
    push_u32(&mut rsrc, 1);
    push_u32(&mut rsrc, 0x8000_0000 | grp_lang_off);

    // 4. 语言目录（0x0409）
    for i in 0..total_leaves {
        for _ in 0..3 {
            push_u32(&mut rsrc, 0);
        }
        push_u16(&mut rsrc, 0);
        push_u16(&mut rsrc, 1);
        let data_entry_off = off_data_entries + (i as u32) * 16;
        push_u32(&mut rsrc, 0x0409);
        push_u32(&mut rsrc, data_entry_off);
    }
    assert_eq!(rsrc.len() as u32, off_data_entries);

    // 组装 8 字节对齐的数据区
    let mut payload_region = Vec::new();
    let mut payload_meta = Vec::with_capacity(total_leaves);
    for f in &frames {
        pad8(&mut payload_region);
        let p_off = off_payloads + payload_region.len() as u32;
        payload_region.extend_from_slice(f.data);
        payload_meta.push((p_off, f.data.len() as u32));
    }
    pad8(&mut payload_region);
    let grp_off = off_payloads + payload_region.len() as u32;
    payload_region.extend_from_slice(&grp);
    payload_meta.push((grp_off, grp.len() as u32));
    pad8(&mut payload_region);

    // 5. IMAGE_RESOURCE_DATA_ENTRY + IMAGE_REL_AMD64_ADDR32NB 重定位记录
    let mut relocs = Vec::with_capacity(total_leaves * 10);
    for (idx, &(p_off, p_size)) in payload_meta.iter().enumerate() {
        let rva_field_off = off_data_entries + (idx as u32) * 16;
        push_u32(&mut rsrc, p_off);
        push_u32(&mut rsrc, p_size);
        push_u32(&mut rsrc, 0);
        push_u32(&mut rsrc, 0);

        push_u32(&mut relocs, rva_field_off);
        push_u32(&mut relocs, 0); // symbol index 0 (.rsrc)
        push_u16(&mut relocs, 0x0003); // IMAGE_REL_AMD64_ADDR32NB
    }
    assert_eq!(rsrc.len() as u32, off_payloads);
    rsrc.extend_from_slice(&payload_region);

    // 6. 封装为 pe-x86-64 COFF Object (.o)
    let raw_data_ptr: u32 = 20 + 40;
    let reloc_ptr: u32 = raw_data_ptr + rsrc.len() as u32;
    let symtab_ptr: u32 = reloc_ptr + relocs.len() as u32;

    let mut obj = Vec::with_capacity(symtab_ptr as usize + 22);
    // COFF File Header (20 bytes)
    push_u16(&mut obj, 0x8664); // IMAGE_FILE_MACHINE_AMD64
    push_u16(&mut obj, 1); // NumberOfSections
    push_u32(&mut obj, 0); // TimeDateStamp
    push_u32(&mut obj, symtab_ptr); // PointerToSymbolTable
    push_u32(&mut obj, 1); // NumberOfSymbols
    push_u16(&mut obj, 0); // SizeOfOptionalHeader
    push_u16(&mut obj, 0); // Characteristics

    // Section Header: .rsrc (40 bytes)
    obj.extend_from_slice(b".rsrc\0\0\0");
    push_u32(&mut obj, 0); // VirtualSize
    push_u32(&mut obj, 0); // VirtualAddress
    push_u32(&mut obj, rsrc.len() as u32); // SizeOfRawData
    push_u32(&mut obj, raw_data_ptr); // PointerToRawData
    push_u32(&mut obj, reloc_ptr); // PointerToRelocations
    push_u32(&mut obj, 0); // PointerToLinenumbers
    push_u16(&mut obj, total_leaves as u16); // NumberOfRelocations
    push_u16(&mut obj, 0); // NumberOfLinenumbers
    push_u32(&mut obj, 0x4030_0040); // INITIALIZED_DATA | ALIGN_4BYTES | MEM_READ

    obj.extend_from_slice(&rsrc);
    obj.extend_from_slice(&relocs);

    // Symbol Table: 1 entry for .rsrc (18 bytes) + 4-byte empty string table
    obj.extend_from_slice(b".rsrc\0\0\0");
    push_u32(&mut obj, 0); // Value
    push_u16(&mut obj, 1); // SectionNumber = 1
    push_u16(&mut obj, 0); // Type = 0
    obj.push(3); // StorageClass = IMAGE_SYM_CLASS_STATIC
    obj.push(0); // NumberOfAuxSymbols = 0
    push_u32(&mut obj, 4); // String table size = 4

    obj
}
