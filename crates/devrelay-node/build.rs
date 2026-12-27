use std::path::PathBuf;
use std::{env, fs};

fn append_header(out: &mut Vec<u8>, data_size: u32, kind: u16, id: u16, flags: u16, lang: u16) {

    out.extend_from_slice(&data_size.to_le_bytes());

    out.extend_from_slice(&32u32.to_le_bytes());

    out.extend_from_slice(&[0xFF, 0xFF]);

    out.extend_from_slice(&kind.to_le_bytes());

    out.extend_from_slice(&[0xFF, 0xFF]);

    out.extend_from_slice(&id.to_le_bytes());

    out.extend_from_slice(&0u32.to_le_bytes());

    out.extend_from_slice(&flags.to_le_bytes());

    out.extend_from_slice(&lang.to_le_bytes());

    out.extend_from_slice(&0u32.to_le_bytes());

    out.extend_from_slice(&0u32.to_le_bytes());
}

fn pad_dword(out: &mut Vec<u8>) {

    while !out.len().is_multiple_of(4) {

        out.push(0);
    }
}

fn append_ico_group(res: &mut Vec<u8>, ico: &[u8], group_id: u16, next_icon_id: &mut u16) {

    assert!(ico.len() >= 6 && ico[0..4] == [0, 0, 1, 0], "invalid ICO header");

    let count = u16::from_le_bytes([ico[4], ico[5]]);

    let entries_end = 6 + usize::from(count) * 16;

    assert!(count > 0 && ico.len() >= entries_end, "truncated ICO directory");

    let mut group = Vec::with_capacity(6 + usize::from(count) * 14);

    group.extend_from_slice(&ico[0..6]);

    for index in 0..count {

        let base = 6 + usize::from(index) * 16;

        let entry = &ico[base..base + 16];

        let size = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]);

        let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]);

        let start = offset as usize;

        let end = start.checked_add(size as usize).expect("ICO frame overflow");

        assert!(end <= ico.len(), "ICO frame out of bounds");

        let icon_id = *next_icon_id;

        *next_icon_id = next_icon_id.checked_add(1).expect("icon resource ID overflow");

        append_header(res, size, 3, icon_id, 0x1010, 0x0409);

        res.extend_from_slice(&ico[start..end]);

        pad_dword(res);

        group.extend_from_slice(&entry[0..12]);

        group.extend_from_slice(&icon_id.to_le_bytes());
    }

    let group_size = u32::try_from(group.len()).expect("group icon directory overflow");

    append_header(res, group_size, 14, group_id, 0x1030, 0x0409);

    res.extend_from_slice(&group);

    pad_dword(res);
}

fn main() {

    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("missing CARGO_MANIFEST_DIR"));

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("missing OUT_DIR"));

    let mut res = Vec::new();

    append_header(&mut res, 0, 0, 0, 0, 0);

    let mut next_icon_id = 1u16;

    for (group_id, file) in [
        (1u16, "assets/icon.ico"),
        (2u16, "assets/icon-active.ico"),
        (3u16, "assets/icon-pairing.ico"),
    ] {

        println!("cargo:rerun-if-changed={file}");

        let ico = fs::read(manifest_dir.join(file)).unwrap_or_else(|e| panic!("failed to read {file}: {e}"));

        append_ico_group(&mut res, &ico, group_id, &mut next_icon_id);
    }

    let res_path = out_dir.join("icon.res");

    fs::write(&res_path, res).expect("failed to write icon.res");

    println!("cargo:rustc-link-arg={}", res_path.display());
}
