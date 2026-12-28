//! Save file auto-detection, ported 1:1 from src/detect-save.js

use crate::logger::Logger;
use crate::swish_crypto;
use crate::util::{read_u16_le, read_u32_le};
use serde_json::{json, Value};

pub fn detect(buffer: &[u8], logger: &Logger) -> Option<Value> {
    if buffer.len() < 100 {
        return None;
    }
    let size = buffer.len();
    let log = |msg: &str| logger.info("Detect", msg);
    log(&format!("Analyzing {} bytes (0x{:X})", size, size));

    // === Gen 8 BDSP (SaveData.bin) ===
    if (0xEEF00..=0xF0000).contains(&size) {
        let count = buffer[0x148A8];
        if (1..=6).contains(&count) {
            let pv = read_u32_le(buffer, 0x14098);
            let sv = (pv >> 13) & 31;
            if sv <= 29 {
                log(&format!("BDSP detected: party_count={}, pv=0x{:x}", count, pv));
                return Some(json!({"generation": 8, "saveType": "gen8bdsp", "version": "brilliantdiamond", "name": "Pokemon BDSP (Auto)"}));
            }
        }
    }

    // === Gen 5 NDS (BW/B2W2) ===
    let is_nds_size = (0x70000..=0x90000).contains(&size);
    if is_nds_size {
        let tail_start = size.saturating_sub(256);
        let tail = String::from_utf8_lossy(&buffer[tail_start..]);
        let has_desmume_footer = tail.contains("-DESMUME SAVE") || tail.contains("DESMUME SAVE");

        let mut has_beef = false;
        let mut off = 0x1FFFCusize;
        while off < size.min(0x90000) {
            if off + 4 <= size && read_u32_le(buffer, off) == 0x42454546 {
                has_beef = true;
                break;
            }
            off += 0x20000;
        }

        let mut has_gen5_party = false;
        if size >= 0x19400 {
            let count_a = read_u32_le(buffer, 0x18E04);
            let count_b = read_u32_le(buffer, 0x3CE04);
            if (1..=6).contains(&count_a) || (1..=6).contains(&count_b) {
                has_gen5_party = true;
            }
        }

        if has_gen5_party || (has_beef && has_desmume_footer) {
            log(&format!("Gen5 NDS detected: BEEF={}, DesmME={}, party={}", has_beef, has_desmume_footer, has_gen5_party));
            return Some(json!({"generation": 5, "saveType": "gen5", "version": "black", "name": "Pokemon Gen 5 (Auto)"}));
        }
    }

    // === Gen 4 NDS ===
    let is_nds4_size = (0x40000..=0x80000).contains(&size);
    if is_nds4_size && !is_nds_size {
        let mut block_off = 0usize;
        while block_off < size.min(0x80000) {
            let mut party_off = 0usize;
            while party_off < 0x1000 {
                let abs = block_off + party_off;
                party_off += 0x200;
                if abs + 0x100 > size {
                    continue;
                }
                let count = buffer[abs];
                if !(1..=6).contains(&count) {
                    continue;
                }
                let mut valid = true;
                for i in 0..count as usize {
                    let sp = read_u16_le(buffer, abs + 0x68 + i * 2);
                    if sp == 0 || sp > 1025 {
                        valid = false;
                        break;
                    }
                }
                if valid {
                    log(&format!("Gen4 NDS detected at offset 0x{:x}", abs));
                    return Some(json!({"generation": 4, "saveType": "gen4", "version": "diamond", "name": "Pokemon Gen 4 (Auto)"}));
                }
            }
            block_off += 0x20000;
        }
    }

    // === Gen 3 GBA ===
    if (0x8000..=0x40000).contains(&size) {
        const SIZE_SECTOR: usize = 0x1000;
        const SIZE_MAIN: usize = 0xE000;
        const COUNT_MAIN: usize = 14;
        const GBA_MAGIC: u32 = 0x08012025;

        let has_valid_sector_structure = |slot: usize, strict: bool| -> bool {
            let start = slot * SIZE_MAIN;
            if start + SIZE_MAIN > size {
                return false;
            }
            let mut bit_track: u32 = 0;
            let mut sector_count = 0usize;
            let mut ofs = start;
            while ofs < start + SIZE_MAIN {
                if ofs + 0xFFC > size {
                    return false;
                }
                let id = read_u16_le(buffer, ofs + 0xFF4);
                let magic = read_u32_le(buffer, ofs + 0xFF8);
                if strict {
                    if id as usize >= COUNT_MAIN || magic != GBA_MAGIC {
                        return false;
                    }
                } else if id >= 20 {
                    return false;
                }
                bit_track |= 1 << id;
                sector_count += 1;
                ofs += SIZE_SECTOR;
            }
            if strict {
                sector_count == COUNT_MAIN && bit_track == 0x3FFF
            } else {
                sector_count >= 10
            }
        };

        if has_valid_sector_structure(0, true)
            || has_valid_sector_structure(1, true)
            || has_valid_sector_structure(0, false)
            || has_valid_sector_structure(1, false)
        {
            let find_sector1 = |slot: usize| -> Option<usize> {
                let start = slot * SIZE_MAIN;
                let mut ofs = start;
                while ofs < start + SIZE_MAIN {
                    if ofs + 0xFF4 > buffer.len() {
                        ofs += SIZE_SECTOR;
                        continue;
                    }
                    if read_u16_le(buffer, ofs + 0xFF4) == 1 {
                        return Some(ofs);
                    }
                    ofs += SIZE_SECTOR;
                }
                None
            };
            let sec1_0 = find_sector1(0);
            let sec1_1 = find_sector1(1);
            let mut detected_version = "ruby";
            for sec1 in [sec1_0, sec1_1].into_iter().flatten() {
                let rse_count = read_u32_le(buffer, sec1 + 0x0234);
                let frlg_count = buffer.get(sec1 + 0x0034).copied().unwrap_or(0) as u32;
                log(&format!("Gen3 Sector1 at 0x{:x}: RSE_teamCount={}, FRLG_teamCount={}", sec1, rse_count, frlg_count));
                let rse_valid = (1..=6).contains(&rse_count);
                let frlg_valid = (1..=6).contains(&frlg_count);
                if rse_valid && !frlg_valid {
                    detected_version = "ruby";
                    break;
                }
                if frlg_valid && !rse_valid {
                    detected_version = "firered";
                    break;
                }
                if rse_valid && frlg_valid {
                    detected_version = "ruby";
                    break;
                }
            }
            log(&format!("Gen3 GBA detected: valid sector structure found, version={}", detected_version));
            return Some(json!({"generation": 3, "saveType": "gen3", "version": detected_version, "name": "Pokemon Gen 3 (Auto)"}));
        }
    }

    // === Gen 6/7 3DS ===
    if (0x50000..=0x200000).contains(&size) {
        let mut beef_count = 0;
        let limit = size.saturating_sub(8).min(0x200000);
        let mut off = 0usize;
        while off < limit {
            if read_u32_le(buffer, off) == 0x42454546 {
                beef_count += 1;
                if beef_count >= 2 {
                    break;
                }
            }
            off += 4;
        }
        if beef_count >= 1 {
            log(&format!("3DS detected with {} BEEF blocks, trying Gen7...", beef_count));
            return Some(json!({"generation": 7, "saveType": "gen7", "version": "moon", "name": "Pokemon Gen 7 (Auto)"}));
        }
    }

    // === Gen 6/7 3DS (small Citra saves) ===
    if (0x40000..0x50000).contains(&size) {
        let tail_start = size.saturating_sub(0x1000);
        let mut off = tail_start;
        while off < size.saturating_sub(8) {
            if read_u32_le(buffer, off) == 0x42454546 {
                log(&format!("Small 3DS save detected with BEEF at 0x{:x}, trying Gen7...", off));
                return Some(json!({"generation": 7, "saveType": "gen7", "version": "moon", "name": "Pokemon Gen 7 (Auto)"}));
            }
            off += 4;
        }
    }

    // === Gen 2 (GSC) ===
    if size >= 0x7000 {
        for pc_offset in [0x288Ausize, 0x10E8, 0x2865, 0x1A65] {
            if pc_offset + 7 > size {
                continue;
            }
            let count2 = buffer[pc_offset];
            if !(1..=6).contains(&count2) {
                continue;
            }
            let mut valid = true;
            for i in 0..count2 as usize {
                let sid = buffer[pc_offset + 1 + i];
                if sid == 0 {
                    valid = false;
                    break;
                }
            }
            if valid && buffer.get(pc_offset + 1 + count2 as usize).copied() == Some(0xFF) {
                log(&format!("Gen2 detected at offset 0x{:x}, count={}", pc_offset, count2));
                return Some(json!({"generation": 2, "saveType": "gen2", "version": "gold", "name": "Pokemon Gen 2 (Auto)"}));
            }
        }
    }

    // === Gen 1 (RBY) ===
    if (0x7000..=0x9000).contains(&size) {
        let g1_party_off = 0x2F2Cusize;
        if g1_party_off + 7 <= size {
            let count1 = buffer[g1_party_off];
            if (1..=6).contains(&count1) {
                let mut valid = true;
                for i in 0..count1 as usize {
                    let sid = buffer[g1_party_off + 1 + i];
                    if sid == 0 {
                        valid = false;
                        break;
                    }
                }
                if valid {
                    log("Gen1 detected at Bulbapedia offset 0x2F2C");
                    return Some(json!({"generation": 1, "saveType": "gen1", "version": "red", "name": "Pokemon Gen 1 (Auto)"}));
                }
            }
        }
        let limit = size.saturating_sub(400).min(0x8000);
        for i in 0..limit {
            let count1 = buffer[i];
            if !(1..=6).contains(&count1) {
                continue;
            }
            let mut valid = true;
            let mut sp_list = Vec::new();
            for j in 0..count1 as usize {
                let sid = buffer[i + 1 + j];
                if sid == 0 {
                    valid = false;
                    break;
                }
                sp_list.push(sid);
            }
            if !valid {
                continue;
            }
            if buffer.get(i + 1 + count1 as usize).copied() != Some(0xFF) {
                continue;
            }
            let mon_start = i + 1 + 7 + 66;
            if mon_start + 0x1E < size {
                let mon_sp = buffer[mon_start];
                let mon_lv = buffer[mon_start + 0x21];
                if mon_sp == sp_list[0] && (1..=100).contains(&mon_lv) {
                    log(&format!("Gen1 detected via search at offset 0x{:x}", i));
                    return Some(json!({"generation": 1, "saveType": "gen1", "version": "red", "name": "Pokemon Gen 1 (Auto)"}));
                }
            }
        }
    }

    // === SwishCrypto (Sw/Sh/PLA/ZA) detection ===
    if size >= 0x10000 && swish_crypto::is_valid(buffer) {
        let blocks = swish_crypto::decrypt(buffer);
        let party_block = blocks.iter().find(|b| b.key == swish_crypto::K_PARTY);
        let party_block_za = blocks.iter().find(|b| b.key == swish_crypto::K_PARTY_ZA);

        if party_block_za.is_some() {
            log(&format!("SwishCrypto Z-A detected: {} bytes, blocks={}", size, blocks.len()));
            return Some(json!({"generation": 9, "saveType": "gen9za", "version": "legendsza", "name": "Pokemon Legends Z-A (Auto)"}));
        }
        if let Some(pb) = party_block {
            let is_pa8 = pb.data.len() == 376 * 6 + 4;
            if is_pa8 {
                log(&format!("SwishCrypto PLA detected: {} bytes, blocks={}", size, blocks.len()));
                return Some(json!({"generation": 8, "saveType": "gen8pla", "version": "legendsarceus", "name": "Pokemon Legends Arceus (Auto)"}));
            }
            log(&format!("SwishCrypto Sw/Sh detected: {} bytes, blocks={}", size, blocks.len()));
            return Some(json!({"generation": 8, "saveType": "gen8swsh", "version": "sword", "name": "Pokemon Sw/Sh (Auto)"}));
        }
        if size < 1500000 {
            log(&format!("SwishCrypto PLA detected (size heuristic): {} bytes", size));
            return Some(json!({"generation": 8, "saveType": "gen8pla", "version": "legendsarceus", "name": "Pokemon Legends Arceus (Auto)"}));
        } else if size > 2500000 {
            log(&format!("SwishCrypto Z-A detected (size heuristic): {} bytes", size));
            return Some(json!({"generation": 9, "saveType": "gen9za", "version": "legendsza", "name": "Pokemon Legends Z-A (Auto)"}));
        }
        log(&format!("SwishCrypto save detected ({} bytes)", size));
        return Some(json!({"generation": 8, "saveType": "gen8swsh", "version": "sword", "name": "Pokemon Sw/Sh (Auto)"}));
    }

    // === Encrypted save detection ===
    if size >= 0x10000 {
        let sample_size = size.min(65536);
        let mut freq = [0u32; 256];
        for &b in &buffer[..sample_size] {
            freq[b as usize] += 1;
        }
        let mut entropy = 0.0f64;
        for &f in freq.iter() {
            if f > 0 {
                let p = f as f64 / sample_size as f64;
                entropy -= p * p.log2();
            }
        }
        if entropy > 7.95 {
            log(&format!("Encrypted save detected: entropy={:.3} bits/byte ({} bytes)", entropy, size));
            return Some(json!({"generation": 0, "saveType": "encrypted", "version": "unknown", "name": "Save encriptado (Ryujinx Sw/Sh)", "encrypted": true}));
        }
    }

    // === Gen 8 Sw/Sh (SCBlock format) ===
    if size >= 0x10000 {
        let possible_count = read_u32_le(buffer, 0);
        if possible_count > 0 && possible_count < 1000 {
            let block_type = read_u32_le(buffer, 4);
            if block_type <= 10 {
                log(&format!("Gen8 Sw/Sh SCBlock detected (blocks={})", possible_count));
                return Some(json!({"generation": 8, "saveType": "gen8", "version": "sword", "name": "Pokemon Sw/Sh (Auto)"}));
            }
        }
    }

    // === Fallback ===
    log("Primary detection failed, trying fallback parsers...");
    if (0x7000..=0x9000).contains(&size) {
        log("Fallback: 32KB file, assuming Gen1 RBY");
        return Some(json!({"generation": 1, "saveType": "gen1", "version": "red", "name": "Pokemon Gen 1 (Auto)"}));
    }
    if size >= 0x40000 {
        log("Fallback: assuming Gen5 NDS");
        return Some(json!({"generation": 5, "saveType": "gen5", "version": "black", "name": "Pokemon Gen 5 (Auto)"}));
    }
    log("Detection failed");
    None
}
