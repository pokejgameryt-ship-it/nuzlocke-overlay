//! Native save parser, ported 1:1 from src/save-parser.js (Gen 1-9).
//! Returns the same JSON objects (fields and values) as the JS implementation.
//!
//! `parse_catching` mirrors the JS try/catch behavior used by the watcher.

use crate::gen::bdsp_block_position::BDSP_BLOCK_POSITION;
use crate::gen::gen1_species_map::gen1_internal_to_national;
use crate::gen::gen3_block_positions::GEN3_BLOCK_POSITIONS;
use crate::gen::gen4_char_table::GEN4_CHAR_TABLE;
use crate::gen::pk4_shuffle_positions::PK4_SHUFFLE_POSITIONS;
use crate::gen::pk5_shuffle_orders::PK5_SHUFFLE_ORDERS;
use crate::gen::pokemon_data::get_pokemon_name;
use crate::gen::regional_forms::regional_form;
use crate::gen::rr_species_map::rr_to_national;
use crate::logger::Logger;
use crate::swish_crypto;
use crate::util::*;
use serde_json::{json, Value};

/// Like `parse` but catches panics and returns them as Err (JS try/catch parity).
pub fn parse_catching(buffer: &[u8], game_info: &Value, logger: &Logger) -> Result<Vec<Value>, String> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parse(buffer, game_info, logger)));
    match result {
        Ok(team) => Ok(team),
        Err(e) => {
            let msg = if let Some(s) = e.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = e.downcast_ref::<String>() {
                s.clone()
            } else {
                "parser panicked".to_string()
            };
            Err(msg)
        }
    }
}

fn basic_mon(species_id: u16, nickname: &str, is_shiny: bool, is_nicknamed: bool, level: u32, form: Value) -> Value {
    json!({
        "speciesId": species_id,
        "nickname": nickname,
        "isShiny": is_shiny,
        "isNicknamed": is_nicknamed,
        "level": level,
        "form": form,
    })
}

pub fn parse(buffer: &[u8], game_info: &Value, logger: &Logger) -> Vec<Value> {
    if buffer.is_empty() || game_info.get("generation").and_then(|g| g.as_i64()).is_none() {
        logger.error("Parser", "parse() called with invalid args");
        return Vec::new();
    }
    let generation = game_info.get("generation").and_then(|g| g.as_i64()).unwrap_or(0);
    let version = game_info
        .get("version")
        .and_then(|v| v.as_str())
        .or_else(|| game_info.get("game").and_then(|v| v.as_str()))
        .unwrap_or("?");
    logger.info("Parser", &format!("Parsing save: {} bytes, gen={}, game={}", buffer.len(), generation, version));

    let mut data: Vec<u8> = buffer.to_vec();

    let trimmed = trim_dsv_format(buffer);
    if trimmed.len() < data.len() {
        logger.info("Parser", &format!("Trimmed .dsv footer: {} -> {} bytes (removed {})", data.len(), trimmed.len(), data.len() - trimmed.len()));
        data = trimmed;
    }

    if data.len() > 0x200 {
        let header = String::from_utf8_lossy(&data[..16]).to_string();
        if header.contains("DSTK") || header.contains("DESMUME") {
            data = data[0x200..].to_vec();
            logger.info("Parser", &format!("Detected DSTK header, skipping 512 bytes. Remaining: {}", data.len()));
        } else if read_u32_le(&data, 0) == 0x4445534D {
            data = data[0x200..].to_vec();
            logger.info("Parser", &format!("Detected DESM header, skipping 512 bytes. Remaining: {}", data.len()));
        }
    }

    logger.info("Parser", &format!("Final data size: {} bytes, dispatching to gen{} parser", data.len(), generation));

    let result = match generation {
        1 => parse_gen1(&data, logger),
        2 => parse_gen2(&data),
        3 => parse_gen3(&data, game_info, logger),
        4 => parse_gen4(&data, logger),
        5 => parse_gen5(&data, logger),
        6 => parse_gen6(&data, logger),
        7 => parse_gen7(&data, logger),
        8 => parse_gen8(&data, game_info, logger),
        9 => parse_gen9(&data, game_info, logger),
        _ => {
            logger.error("Parser", &format!("Unsupported generation: {}", generation));
            Vec::new()
        }
    };

    logger.info("Parser", &format!("Parse result: {} Pokemon found", result.len()));
    for (i, p) in result.iter().enumerate() {
        logger.info(
            "Parser",
            &format!(
                "  P{}: species={} nickname=\"{}\" level={} shiny={} form={}",
                i + 1,
                p.get("speciesId").and_then(|v| v.as_i64()).unwrap_or(0),
                p.get("nickname").and_then(|v| v.as_str()).unwrap_or(""),
                p.get("level").and_then(|v| v.as_i64()).unwrap_or(0),
                p.get("isShiny").and_then(|v| v.as_bool()).unwrap_or(false),
                p.get("form").map(|v| js_string(v)).unwrap_or_default()
            ),
        );
    }
    result
}

fn trim_dsv_format(buffer: &[u8]) -> Vec<u8> {
    if buffer.len() < 128 {
        return buffer.to_vec();
    }
    let tail_start = buffer.len().saturating_sub(256);
    let tail = String::from_utf8_lossy(&buffer[tail_start..]).to_string();
    if tail.contains("-DESMUME SAVE-") {
        if let Some(snip_idx) = tail.find("|<--") {
            let trim_to = buffer.len() - (buffer.len() - tail_start).min(256) + snip_idx;
            if trim_to > 0 && trim_to <= buffer.len() {
                return buffer[..trim_to].to_vec();
            }
        }
        if buffer.len() > 0x80000 && buffer.len() <= 0x81000 {
            return buffer[..0x80000].to_vec();
        }
    }
    buffer.to_vec()
}

// ==================== GEN 1 ====================
fn parse_gen1(buffer: &[u8], logger: &Logger) -> Vec<Value> {
    if buffer.len() < 0x100 {
        return Vec::new();
    }
    logger.info("Gen1", &format!("Parsing {} byte save", buffer.len()));
    let party_offsets = [0x2F2Cusize, 0x0F2C, 0x2F2D, 0x0F2D, 0x2F2B, 0x0F2B, 0x302C, 0x102C, 0x2E2C, 0x0E2C];
    for off in party_offsets {
        let result = try_gen1_at(buffer, off);
        if !result.is_empty() {
            logger.info("Gen1", &format!("Found party at offset 0x{:x}", off));
            return result;
        }
    }
    search_gen1_party(buffer, logger)
}

fn has_ascii_letter(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_alphabetic())
}

fn try_gen1_at(buffer: &[u8], off: usize) -> Vec<Value> {
    if off + 404 > buffer.len() {
        return Vec::new();
    }
    let party_count = buffer[off] as usize;
    if !(1..=6).contains(&party_count) {
        return Vec::new();
    }
    let mut internal_ids = Vec::with_capacity(party_count);
    for i in 0..party_count {
        let sid = buffer[off + 1 + i];
        if sid == 0 {
            return Vec::new();
        }
        internal_ids.push(sid);
    }
    let mon_start = off + 8;
    for i in 0..party_count {
        let mon_off = mon_start + i * 44;
        if mon_off + 44 > buffer.len() {
            return Vec::new();
        }
        let mon_species = buffer[mon_off];
        let level = buffer[mon_off + 0x21];
        if mon_species != internal_ids[i] || !(1..=100).contains(&level) {
            return Vec::new();
        }
    }
    let mut pokemon = Vec::new();
    for i in 0..party_count {
        let mon_off = mon_start + i * 44;
        let internal_id = internal_ids[i];
        let species_id = gen1_internal_to_national(internal_id);
        if species_id == 0 {
            continue;
        }
        let level = buffer[mon_off + 0x21];
        let ot_name_off = mon_start + (party_count * 44) + (i * 11);
        let nick_off = mon_start + (party_count * 44) + (party_count * 11) + (i * 11);
        let mut nickname = if nick_off + 11 <= buffer.len() {
            read_gen1_string(buffer, nick_off, 11)
        } else {
            String::new()
        };
        if nickname.is_empty() || !has_ascii_letter(&nickname) {
            nickname = if ot_name_off + 11 <= buffer.len() {
                read_gen1_string(buffer, ot_name_off, 11)
            } else {
                String::new()
            };
        }
        if nickname.is_empty() || !has_ascii_letter(&nickname) {
            nickname = get_pokemon_name(species_id).to_string();
        }
        let lv = level.max(1).min(100) as u32;
        pokemon.push(basic_mon(species_id, &nickname, false, !nickname.is_empty(), lv, json!(0)));
    }
    pokemon
}

struct Gen1Candidate {
    offset: usize,
    count: usize,
    species: Vec<u8>,
    score: i64,
    party_data: usize,
    mon_stride: usize,
    nick_offset: usize,
    level_offset: usize,
}

fn search_gen1_party(buffer: &[u8], logger: &Logger) -> Vec<Value> {
    logger.info("Gen1", "Searching entire file for party data...");
    const MON_SIZE: usize = 44;
    let mut candidates: Vec<Gen1Candidate> = Vec::new();

    if buffer.len() <= MON_SIZE {
        return Vec::new();
    }
    for i in 0..(buffer.len() - MON_SIZE) {
        let count = buffer[i] as usize;
        if !(1..=6).contains(&count) {
            continue;
        }
        let mut valid = true;
        let mut species = Vec::with_capacity(count);
        for j in 0..count {
            let s = buffer[i + 1 + j];
            if s == 0 || s > 190 {
                valid = false;
                break;
            }
            species.push(s);
        }
        if !valid || species.is_empty() {
            continue;
        }

        for mon_start in [i + 7, i + 8] {
            if mon_start + count * MON_SIZE > buffer.len() {
                continue;
            }
            let mut match_score: i64 = 0;
            let mut has_non_zero = false;
            for m in 0..count {
                let mp = mon_start + m * MON_SIZE;
                if mp + 0x22 >= buffer.len() {
                    match_score = 0;
                    break;
                }
                let mon_sp = buffer[mp];
                if mon_sp != species[m] {
                    match_score = 0;
                    break;
                }
                let level = buffer[mp + 0x21];
                if !(1..=100).contains(&level) {
                    match_score = 0;
                    break;
                }
                let cur_hp = read_u16_le(buffer, mp + 0x01);
                let max_hp = read_u16_le(buffer, mp + 0x02);
                if cur_hp == 0 || max_hp == 0 || cur_hp > max_hp || max_hp > 999 {
                    match_score = 0;
                    break;
                }
                match_score += 10;
                for b in 1..0x22 {
                    if buffer[mp + b] != 0 {
                        has_non_zero = true;
                        break;
                    }
                }
            }
            if match_score > 0 && has_non_zero {
                let nick_start = mon_start + count * MON_SIZE + count * 11;
                let mut nick_bonus: i64 = 0;
                if nick_start + 11 <= buffer.len() {
                    for k in 0..11 {
                        let c = buffer[nick_start + k];
                        if c == 0x50 || c == 0xFF {
                            break;
                        }
                        if (0x01..=0x1A).contains(&c)
                            || (0x61..=0x7A).contains(&c)
                            || (0x80..=0x99).contains(&c)
                            || c == 0x7D
                        {
                            nick_bonus += 1;
                        }
                    }
                }
                let total_score = match_score + (count as i64 * 20) + nick_bonus * 5;
                candidates.push(Gen1Candidate {
                    offset: i,
                    count,
                    species: species.clone(),
                    score: total_score,
                    party_data: mon_start,
                    mon_stride: MON_SIZE,
                    nick_offset: nick_start,
                    level_offset: 0x21,
                });
                break;
            }
        }
    }

    candidates.sort_by(|a, b| b.score.cmp(&a.score));
    if let Some(best) = candidates.first() {
        if best.score >= 20 {
            logger.info(
                "Gen1",
                &format!(
                    "Found party at 0x{:x} score={} count={} species=[{}]",
                    best.offset,
                    best.score,
                    best.count,
                    best.species.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(",")
                ),
            );
            let mut pokemon = Vec::new();
            for i in 0..best.count {
                let internal_id = best.species[i];
                let species_id = gen1_internal_to_national(internal_id);
                if species_id == 0 {
                    continue;
                }
                let mon_off = best.party_data + i * best.mon_stride;
                let level = *buffer.get(mon_off + best.level_offset).unwrap_or(&5);
                let level = if level == 0 { 5 } else { level };
                let mut nickname = read_gen1_string(buffer, best.nick_offset + i * 11, 11);
                if nickname.is_empty() || !has_ascii_letter(&nickname) {
                    let ot_name_off = best.party_data + best.count * best.mon_stride + i * 11;
                    nickname = read_gen1_string(buffer, ot_name_off, 11);
                }
                if nickname.is_empty() || !has_ascii_letter(&nickname) {
                    nickname = get_pokemon_name(species_id).to_string();
                }
                let lv = level.max(1).min(100) as u32;
                pokemon.push(basic_mon(species_id, &nickname, false, !nickname.is_empty(), lv, json!(0)));
            }
            return pokemon;
        }
    }
    logger.info("Gen1", "No valid party found");
    Vec::new()
}

// ==================== GEN 2 ====================
fn parse_gen2(buffer: &[u8]) -> Vec<Value> {
    if buffer.len() < 0x100 {
        return Vec::new();
    }
    let offsets = [
        (0x288Ausize, 0x288B, 0x2892, 0x29F4, 11usize),
        (0x10E8, 0x10E9, 0x10F0, 0x1252, 11),
        (0x2865, 0x2866, 0x286D, 0x29CF, 11),
        (0x1A65, 0x1A66, 0x1A6D, 0x1BCF, 11),
    ];
    for (party_count, species_list, party_data, nick_offset, nick_len) in offsets {
        let result = try_gen2(buffer, party_count, species_list, party_data, nick_offset, nick_len);
        if !result.is_empty() {
            return result;
        }
    }
    Vec::new()
}

fn try_gen2(buffer: &[u8], party_count_off: usize, species_list_off: usize, party_data: usize, nick_offset: usize, nick_len: usize) -> Vec<Value> {
    if party_count_off >= buffer.len() {
        return Vec::new();
    }
    let party_count = buffer[party_count_off] as usize;
    if !(1..=6).contains(&party_count) {
        return Vec::new();
    }
    let mut species_ids = Vec::with_capacity(party_count);
    for i in 0..party_count {
        let sid = read_u8(buffer, species_list_off + i);
        if sid == 0 {
            return Vec::new();
        }
        species_ids.push(sid as u16);
    }
    const MON_SIZE: usize = 48;
    let mut pokemon = Vec::new();
    for i in 0..party_count {
        let species_id = species_ids[i];
        let mut nickname = read_gen1_string(buffer, nick_offset + i * nick_len, nick_len);
        if nickname.is_empty() || !has_ascii_letter(&nickname) {
            nickname = get_pokemon_name(species_id).to_string();
        }
        let mon_base = party_data + i * MON_SIZE;
        let level = read_u8(buffer, mon_base + 0x1F);
        let level = if level == 0 { 1 } else { level };

        let mut is_shiny = false;
        let dv_offset = mon_base + 0x01;
        if dv_offset + 4 <= buffer.len() {
            let atk_def = buffer[dv_offset];
            let spc = buffer[dv_offset + 3];
            is_shiny = (atk_def & 0x0F) == 10
                && ((atk_def >> 4) & 0x0F) == 10
                && (spc & 0x0F) == 10
                && ((spc >> 4) & 0x0F) == 10;
        }
        let lv = level.max(1).min(100) as u32;
        pokemon.push(basic_mon(species_id, &nickname, is_shiny, !nickname.is_empty(), lv, json!(0)));
    }
    pokemon
}

// ==================== GEN 3 ====================
struct MonData3 {
    pid: u32,
    ot_id: u32,
    species_id: u16,
    level: u8,
    cur_hp: u16,
    max_hp: u16,
    stored_cs: u16,
    computed_cs: u16,
    cs_ok: bool,
    is_unencrypted: bool,
}

const SIZE_3PARTY: usize = 100;
const SIZE_SECTOR: usize = 0x1000;
const SIZE_MAIN: usize = 0xE000;
const COUNT_MAIN: usize = 14;
const GBA_MAGIC: u32 = 0x08012025;

fn gen3_slot_valid(buffer: &[u8], slot: usize) -> bool {
    let start = slot * SIZE_MAIN;
    if start + SIZE_MAIN > buffer.len() {
        return false;
    }
    let mut bit_track: u32 = 0;
    let mut valid_sectors = 0usize;
    let mut ofs = start;
    while ofs < start + SIZE_MAIN {
        if ofs + 0xFFC > buffer.len() {
            return false;
        }
        let id = read_u16_le(buffer, ofs + 0xFF4);
        if id as usize >= COUNT_MAIN {
            return false;
        }
        let magic = read_u32_le(buffer, ofs + 0xFF8);
        if magic != GBA_MAGIC {
            return false;
        }
        bit_track |= 1 << id;
        valid_sectors += 1;
        ofs += SIZE_SECTOR;
    }
    valid_sectors == COUNT_MAIN && bit_track == 0x3FFF
}

fn gen3_find_sector(buffer: &[u8], slot: usize, target_id: u16) -> Option<usize> {
    let start = slot * SIZE_MAIN;
    let end = start + SIZE_MAIN;
    let mut ofs = start;
    while ofs < end {
        if ofs + 0xFF4 > buffer.len() {
            ofs += SIZE_SECTOR;
            continue;
        }
        if read_u16_le(buffer, ofs + 0xFF4) == target_id {
            return Some(ofs);
        }
        ofs += SIZE_SECTOR;
    }
    None
}

fn gen3_decrypt_and_read(buffer: &[u8], pokemon_file_ofs: usize) -> Option<MonData3> {
    if pokemon_file_ofs + SIZE_3PARTY > buffer.len() {
        return None;
    }
    let pid = read_u32_le(buffer, pokemon_file_ofs);
    let ot_id = read_u32_le(buffer, pokemon_file_ofs + 0x04);
    if pid == 0 {
        return None;
    }
    let mut raw_data = [0u8; 48];
    raw_data.copy_from_slice(&buffer[pokemon_file_ofs + 0x20..pokemon_file_ofs + 0x20 + 48]);

    let has_data = raw_data.iter().any(|&b| b != 0x00 && b != 0xFF);
    if !has_data {
        return None;
    }
    let stored_cs = read_u16_le(buffer, pokemon_file_ofs + 0x1C);
    let raw_species = read_u16_le(&raw_data, 0x00);
    let is_unencrypted = stored_cs == 0 && (1..=1025).contains(&raw_species);

    let mut data48 = [0u8; 48];
    let computed_cs: u16;
    let cs_ok: bool;
    let is_cfru: bool;

    if is_unencrypted {
        data48 = raw_data;
        computed_cs = 0;
        cs_ok = true;
        is_cfru = true;
    } else {
        let seed = pid ^ ot_id;
        for b in (0..48).step_by(4) {
            let v = read_u32_le(&raw_data, b) ^ seed;
            write_u32_le(&mut data48, b, v);
        }
        let mut cs: u32 = 0;
        for i in (0..48).step_by(2) {
            cs = (cs + read_u16_le(&data48, i) as u32) & 0xFFFF;
        }
        computed_cs = cs as u16;
        cs_ok = stored_cs == computed_cs;
        is_cfru = false;
    }

    let mut unshuffled = [0u8; 48];
    if is_cfru {
        unshuffled = data48;
    } else {
        let sv = (pid % 24) as usize;
        for blk in 0..4 {
            let src_block = GEN3_BLOCK_POSITIONS[sv * 4 + blk];
            let src_off = src_block * 12;
            let dst_off = blk * 12;
            unshuffled[dst_off..dst_off + 12].copy_from_slice(&data48[src_off..src_off + 12]);
        }
    }

    let mut species_id = read_u16_le(&unshuffled, 0x00);
    if is_cfru && species_id > 0 {
        let mapped = rr_to_national(species_id);
        if mapped > 0 {
            species_id = mapped;
        }
    }
    let raw_level = read_u8(buffer, pokemon_file_ofs + 0x54);
    let level = if raw_level == 0 { 1 } else { raw_level.max(1).min(100) };
    let cur_hp = read_u16_le(buffer, pokemon_file_ofs + 0x56);
    let max_hp = read_u16_le(buffer, pokemon_file_ofs + 0x58);

    Some(MonData3 {
        pid,
        ot_id,
        species_id,
        level,
        cur_hp,
        max_hp,
        stored_cs,
        computed_cs,
        cs_ok,
        is_unencrypted: is_cfru || is_unencrypted,
    })
}

fn gen3_build_result(buffer: &[u8], ofs: usize, mon: &MonData3, i: usize, logger: &Logger) -> Option<Value> {
    if !mon.cs_ok && !mon.is_unencrypted {
        logger.debug("Gen3", &format!("  Pokemon {}: checksum mismatch (csOk=false), skipping", i));
        return None;
    }
    if mon.species_id == 0 || mon.species_id > 1025 {
        logger.debug("Gen3", &format!("  Pokemon {}: invalid species {}, skipping", i, mon.species_id));
        return None;
    }
    let mut has_stats = false;
    let mut s = 0x56usize;
    while s < 0x64 {
        if read_u16_le(buffer, ofs + s) > 0 {
            has_stats = true;
            break;
        }
        s += 2;
    }
    if !has_stats {
        logger.debug("Gen3", &format!("  Pokemon {}: all stats zero, skipping", i));
        return None;
    }
    let raw_nickname = read_gen3_string(buffer, ofs + 0x08, 10);
    let ot_name = read_gen3_string(buffer, ofs + 0x12, 7);

    let mut nickname = raw_nickname.clone();
    let has_alnum = |s: &str| s.chars().any(|c| c.is_ascii_alphanumeric());
    if !raw_nickname.is_empty() && !has_alnum(&raw_nickname) {
        nickname = get_pokemon_name(mon.species_id).to_string();
    } else if raw_nickname.is_empty() {
        nickname = get_pokemon_name(mon.species_id).to_string();
    }
    let xor_result = (mon.pid ^ mon.ot_id) & 0xFFFF;
    let is_shiny = xor_result < 8;
    let result = basic_mon(
        mon.species_id,
        &nickname,
        is_shiny,
        !nickname.is_empty() && nickname != ot_name,
        mon.level as u32,
        json!(0),
    );
    logger.info(
        "Gen3",
        &format!(
            "  Pokemon {}: species={} \"{}\" lv{} shiny={} HP={}/{} cs={:x}=={:x}?{}",
            i, mon.species_id, nickname, mon.level, is_shiny, mon.cur_hp, mon.max_hp, mon.stored_cs, mon.computed_cs, mon.cs_ok
        ),
    );
    Some(result)
}

fn try_gen3_rse(buffer: &[u8], sector1: usize, logger: &Logger) -> Vec<Value> {
    let team_count_ofs = sector1 + 0x234;
    let team_data_ofs = sector1 + 0x238;
    if team_count_ofs + 4 > buffer.len() {
        return Vec::new();
    }
    let team_count = read_u32_le(buffer, team_count_ofs) as usize;
    logger.info("Gen3-RSE", &format!("teamCount={} at 0x{:x}", team_count, team_count_ofs));
    if !(1..=6).contains(&team_count) {
        return Vec::new();
    }
    let mut pokemon = Vec::new();
    for i in 0..team_count {
        let mon_ofs = team_data_ofs + i * SIZE_3PARTY;
        let mon_data = match gen3_decrypt_and_read(buffer, mon_ofs) {
            Some(m) => m,
            None => {
                logger.debug("Gen3-RSE", &format!("  Pokemon {}: null data", i));
                continue;
            }
        };
        if let Some(result) = gen3_build_result(buffer, mon_ofs, &mon_data, i, logger) {
            pokemon.push(result);
        }
    }
    logger.info("Gen3-RSE", &format!("Parsed {}/{} Pokemon", pokemon.len(), team_count));
    pokemon
}

fn try_gen3_frlg(buffer: &[u8], sector1: usize, logger: &Logger) -> Vec<Value> {
    let team_count_ofs = sector1 + 0x0034;
    let team_data_ofs = sector1 + 0x0038;
    if team_count_ofs + 1 > buffer.len() {
        return Vec::new();
    }
    let team_count = buffer[team_count_ofs] as usize;
    logger.info("Gen3-FRLG", &format!("teamCount={} at 0x{:x}", team_count, team_count_ofs));
    if !(1..=6).contains(&team_count) {
        return Vec::new();
    }
    let mut pokemon = Vec::new();
    for i in 0..team_count {
        let mon_ofs = team_data_ofs + i * SIZE_3PARTY;
        let mon_data = match gen3_decrypt_and_read(buffer, mon_ofs) {
            Some(m) => m,
            None => {
                logger.debug("Gen3-FRLG", &format!("  Pokemon {}: null data", i));
                continue;
            }
        };
        if let Some(result) = gen3_build_result(buffer, mon_ofs, &mon_data, i, logger) {
            pokemon.push(result);
        }
    }
    logger.info("Gen3-FRLG", &format!("Parsed {}/{} Pokemon", pokemon.len(), team_count));
    pokemon
}

fn parse_gen3(buffer: &[u8], game_info: &Value, logger: &Logger) -> Vec<Value> {
    if buffer.len() < 0x800 {
        return Vec::new();
    }
    let version = game_info.get("version").and_then(|v| v.as_str()).unwrap_or("unknown");
    logger.info("Gen3", &format!("Parsing {} byte save (version={})", buffer.len(), version));

    let v0 = gen3_slot_valid(buffer, 0);
    let v1 = gen3_slot_valid(buffer, 1);
    logger.info("Gen3", &format!("Slot validation: slot0={}, slot1={}", v0, v1));

    let mut slots: Vec<usize> = Vec::new();
    if v0 || v1 {
        if v0 && v1 {
            let s0 = gen3_find_sector(buffer, 0, 0);
            let s1 = gen3_find_sector(buffer, 1, 0);
            let counter0 = s0.map(|o| read_u32_le(buffer, o + 0xFFC)).unwrap_or(0);
            let counter1 = s1.map(|o| read_u32_le(buffer, o + 0xFFC)).unwrap_or(0);
            logger.info("Gen3", &format!("Both slots valid: counter0={} counter1={}", counter0, counter1));
            if counter0 >= counter1 {
                slots.push(0);
                slots.push(1);
            } else {
                slots.push(1);
                slots.push(0);
            }
        } else if v0 {
            slots.push(0);
            slots.push(1);
        } else {
            slots.push(1);
            slots.push(0);
        }
    }
    if slots.is_empty() {
        logger.warn("Gen3", "No valid GBA save slots found");
        return Vec::new();
    }
    logger.info("Gen3", &format!("Trying slots: {:?}", slots));

    let is_rse = ["ruby", "sapphire", "emerald", "ruby_sapphire", "emerald_jp"].contains(&version);
    let is_frlg = ["firered", "leafgreen", "firered_leafgreen", "radicalred"].contains(&version);

    for slot in slots {
        logger.info("Gen3", &format!("Trying slot {}", slot));
        let sector1 = match gen3_find_sector(buffer, slot, 1) {
            Some(o) => o,
            None => {
                logger.warn("Gen3", &format!("Slot {}: Sector 1 not found", slot));
                continue;
            }
        };
        logger.info("Gen3", &format!("Slot {} Sector 1 at 0x{:x}", slot, sector1));

        let order: [(&str, fn(&[u8], usize, &Logger) -> Vec<Value>); 2] = if is_rse {
            [("RSE", try_gen3_rse), ("FRLG", try_gen3_frlg)]
        } else if is_frlg {
            [("FRLG", try_gen3_frlg), ("RSE", try_gen3_rse)]
        } else {
            [("RSE", try_gen3_rse), ("FRLG", try_gen3_frlg)]
        };

        for (name, parser) in order {
            logger.info("Gen3", &format!("Trying {} parser", name));
            let result = parser(buffer, sector1, logger);
            if !result.is_empty() {
                return result;
            }
        }
    }
    logger.warn("Gen3", "No valid party data found in any slot");
    Vec::new()
}

// ==================== GEN 4 ====================
fn decrypt_pk4(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 136 {
        return None;
    }
    let mut result = data.to_vec();
    let pid = read_u32_le(&result, 0);
    let checksum = read_u16_le(&result, 6);
    if pid == 0 || pid == 0xFFFFFFFF {
        return None;
    }
    let sv = (pid >> 13) & 31;

    let mut seed = checksum as u32;
    let mut addr = 8usize;
    while addr < 136 {
        seed = 0x41C64E6D_u32.wrapping_mul(seed).wrapping_add(0x6073);
        let xor = ((seed >> 16) & 0xFFFF) as u16;
        let val = read_u16_le(&result, addr) ^ xor;
        write_u16_le(&mut result, addr, val);
        addr += 2;
    }

    if data.len() > 136 {
        let mut pid_seed = pid;
        let mut addr = 136usize;
        while addr < data.len() {
            pid_seed = 0x41C64E6D_u32.wrapping_mul(pid_seed).wrapping_add(0x6073);
            let xor = ((pid_seed >> 16) & 0xFFFF) as u16;
            let val = read_u16_le(&result, addr) ^ xor;
            write_u16_le(&mut result, addr, val);
            addr += 2;
        }
    }

    if sv != 0 && sv < 24 {
        let sv = sv as usize;
        let src = result.clone();
        for i in 0..4 {
            let block_index = PK4_SHUFFLE_POSITIONS[sv * 4 + i];
            result[8 + i * 32..8 + (i + 1) * 32].copy_from_slice(&src[8 + block_index * 32..8 + (block_index + 1) * 32]);
        }
    }
    Some(result)
}

fn is_gen4_block_active(buffer: &[u8], block_offset: usize, block_size: usize) -> bool {
    if block_offset + block_size > buffer.len() {
        return false;
    }
    let footer_offsets = [block_offset + 0xF614, block_offset + 0xDFEC, block_offset + block_size - 0x14];
    for footer_ofs in footer_offsets {
        if footer_ofs + 0x14 > buffer.len() {
            continue;
        }
        let major = read_u32_le(buffer, footer_ofs + 0x10);
        let minor = read_u32_le(buffer, footer_ofs + 0x0C);
        if major == 0xFFFFFFFF && minor == 0xFFFFFFFF {
            return false;
        }
        if major == 0 && minor == 0 {
            continue;
        }
        return true;
    }
    false
}

fn read_gen4_party_pk4(buffer: &[u8], data_offset: usize, count: usize, logger: &Logger) -> Vec<Value> {
    const SIZE_4PARTY: usize = 236;
    if data_offset + count * SIZE_4PARTY > buffer.len() {
        return Vec::new();
    }
    let mut pokemon = Vec::new();
    for i in 0..count {
        let ofs = data_offset + i * SIZE_4PARTY;
        let mon_data = &buffer[ofs..ofs + SIZE_4PARTY];
        let decrypted = match decrypt_pk4(mon_data) {
            Some(d) => d,
            None => continue,
        };
        let pid = read_u32_le(&decrypted, 0);
        let species = read_u16_le(&decrypted, 8);
        if species == 0 || species > 1025 {
            continue;
        }
        let level = if decrypted.len() > 0x90 { decrypted[0x90] as u32 } else { 1 };
        let valid_level = (1..=100).contains(&level);
        let nickname = read_gen4_string(&decrypted, 0x40, 10);
        let ot_name = read_gen4_string(&decrypted, 0x48, 7);
        let tid = read_u16_le(&decrypted, 4);
        let sid = read_u16_le(&decrypted, 6);
        let xor_shiny = ((pid >> 16) ^ (pid & 0xFFFF) ^ tid as u32 ^ sid as u32) & 0xFFFF;
        let is_shiny = pid != 0 && xor_shiny < 16;
        logger.info(
            "Gen4",
            &format!(
                "  PK4 #{}: species={} level={}{} pid=0x{:x} nick=\"{}\" ot=\"{}\" shiny={}",
                i + 1, species, level, if valid_level { "" } else { "(?)" }, pid, nickname, ot_name, is_shiny
            ),
        );
        pokemon.push(basic_mon(
            species,
            &nickname,
            is_shiny,
            !nickname.is_empty(),
            if valid_level { level } else { 1 },
            json!(0),
        ));
    }
    pokemon
}

fn try_gen4_party(buffer: &[u8], block_offset: usize, logger: &Logger) -> Vec<Value> {
    let offsets: [(usize, usize, usize, &str); 3] = [
        (block_offset + 0x94, 1, block_offset + 0x98, "HGSS (0x98)"),
        (block_offset + 0x00, 4, block_offset + 0x08, "DP/Pt (0x00)"),
        (block_offset + 0x00, 1, block_offset + 0x08, "DP/Pt-alt (0x00)"),
    ];
    for (count_ofs, count_size, data_ofs, label) in offsets {
        if count_ofs + count_size > buffer.len() || data_ofs + 236 > buffer.len() {
            continue;
        }
        let party_count = if count_size == 4 {
            read_u32_le(buffer, count_ofs) as usize
        } else {
            read_u8(buffer, count_ofs) as usize
        };
        if !(1..=6).contains(&party_count) {
            continue;
        }
        logger.info("Gen4", &format!("  {}: partyCount={}", label, party_count));
        let result = read_gen4_party_pk4(buffer, data_ofs, party_count, logger);
        if !result.is_empty() {
            return result;
        }
    }
    Vec::new()
}

fn scan_for_gen4_team(buffer: &[u8], logger: &Logger) -> Vec<Value> {
    logger.info("Gen4", "Starting brute-force scan for PK4 structures...");
    let max_scan = buffer.len().min(0x80000);
    if max_scan <= 236 {
        return Vec::new();
    }
    let mut offset = 0usize;
    while offset < max_scan - 236 {
        let pid = read_u32_le(buffer, offset);
        if pid != 0 && pid != 0xFFFFFFFF {
            let test_mon = &buffer[offset..offset + 236];
            if let Some(decrypted) = decrypt_pk4(test_mon) {
                let species = read_u16_le(&decrypted, 8);
                if (1..=1025).contains(&species) {
                    let level = if decrypted.len() > 0x88 { decrypted[0x88] as u32 } else { 0 };
                    let cur_hp = if decrypted.len() > 0x8A { read_u16_le(&decrypted, 0x8A) } else { 0 };
                    let max_hp = if decrypted.len() > 0x8C { read_u16_le(&decrypted, 0x8C) } else { 0 };
                    if (1..=100).contains(&level) && cur_hp > 0 && max_hp > 0 && cur_hp <= max_hp && max_hp <= 999 {
                        logger.info(
                            "Gen4",
                            &format!(
                                "Scan found PK4 at 0x{:x}: species={} level={} HP={}/{}",
                                offset, species, level, cur_hp, max_hp
                            ),
                        );
                        return vec![basic_mon(species, "", false, false, level, json!(0))];
                    }
                }
            }
        }
        offset += 4;
    }
    logger.error("Gen4", "No PK4 found anywhere");
    Vec::new()
}

fn parse_gen4(buffer: &[u8], logger: &Logger) -> Vec<Value> {
    if buffer.len() < 0x10000 {
        return Vec::new();
    }
    logger.info("Gen4", &format!("parseGen4: buffer={} bytes", buffer.len()));
    let mut candidates: Vec<(usize, &str)> = Vec::new();

    if buffer.len() >= 0x80000 {
        let block_a = is_gen4_block_active(buffer, 0x00000, 0x40000);
        let block_b = is_gen4_block_active(buffer, 0x40000, 0x40000);
        logger.info("Gen4", &format!("Block A active: {}, Block B active: {}", block_a, block_b));
        if block_b {
            candidates.push((0x40000, "Block B"));
        }
        if block_a {
            candidates.push((0x00000, "Block A"));
        }
        if !block_a && !block_b {
            candidates.push((0x40000, "Block B (fallback)"));
            candidates.push((0x00000, "Block A (fallback)"));
        }
    }
    if buffer.len() >= 0x40000 && buffer.len() < 0x80000 {
        candidates.push((0x00000, "Single 256KB"));
    }
    if candidates.is_empty() {
        candidates.push((0x00000, "Full buffer"));
    }

    for (offset, label) in candidates {
        logger.info("Gen4", &format!("Trying {} at 0x{:x}", label, offset));
        let result = try_gen4_party(buffer, offset, logger);
        if !result.is_empty() {
            logger.info(
                "Gen4",
                &format!(
                    "FOUND party at {}: {}",
                    label,
                    result
                        .iter()
                        .map(|p| format!(
                            "{}({})",
                            p.get("speciesId").and_then(|v| v.as_i64()).unwrap_or(0),
                            p.get("nickname").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("?")
                        ))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            );
            return result;
        }
    }
    logger.info("Gen4", "Standard offsets failed, trying scan...");
    scan_for_gen4_team(buffer, logger)
}

// ==================== GEN 5 ====================
fn pk5_prng(seed: u32) -> u32 {
    seed.wrapping_mul(0x41C64E6D).wrapping_add(0x6073)
}

struct Pk5Decrypted {
    pid: u32,
    decrypted: Vec<u8>,
    data: Vec<u8>,
    sv: usize,
}

fn decrypt_pk5(pokemon: &[u8]) -> Pk5Decrypted {
    let mut data = pokemon.to_vec();
    let pid = read_u32_le(&data, 0);
    let checksum = read_u16_le(&data, 6);

    let mut seed = checksum as u32;
    let mut addr = 0x08usize;
    while addr < 0x88 {
        seed = pk5_prng(seed);
        let val = read_u16_le(&data, addr) ^ ((seed >> 16) as u16);
        write_u16_le(&mut data, addr, val);
        addr += 2;
    }

    let sv = (((pid & 0x3E000) >> 0xD) % 24) as usize;
    let block_order = PK5_SHUFFLE_ORDERS[sv];
    let mut decrypted = Vec::with_capacity(128);
    for i in 0..4 {
        let start = 0x08 + block_order[i] * 32;
        decrypted.extend_from_slice(&data[start..start + 32]);
    }

    let mut pid_seed = pid;
    let mut addr = 0x88usize;
    while addr < 0xDC {
        pid_seed = pk5_prng(pid_seed);
        let val = read_u32_le(&data, addr) ^ pid_seed;
        write_u32_le(&mut data, addr, val);
        addr += 4;
    }

    Pk5Decrypted { pid, decrypted, data, sv }
}

fn read_pk5_string(buffer: &[u8], offset: usize, max_chars: usize) -> String {
    let mut out = String::new();
    for j in 0..max_chars {
        let ch = read_u16_le(buffer, offset + j * 2);
        if ch == 0 || ch == 0xFFFF {
            break;
        }
        if (0x0020..=0x007E).contains(&ch) {
            out.push(char::from_u32(ch as u32).unwrap());
        } else if (0xFF01..=0xFF5E).contains(&ch) {
            out.push(char::from_u32((ch - 0xFEE0) as u32).unwrap());
        } else if let Some(c) = char::from_u32(ch as u32) {
            out.push(c);
        }
    }
    out.trim().to_string()
}

fn read_gen5_party_pk5(buffer: &[u8], data_offset: usize, count: usize, logger: &Logger) -> Vec<Value> {
    if data_offset + count * 0xDC > buffer.len() {
        return Vec::new();
    }
    let mut pokemon = Vec::new();
    for i in 0..count {
        let pokemon_off = data_offset + i * 0xDC;
        let pokemon_data = &buffer[pokemon_off..pokemon_off + 0xDC];
        let dec = decrypt_pk5(pokemon_data);
        let species_id = read_u16_le(&dec.decrypted, 0);
        let nickname = read_pk5_string(&dec.decrypted, 0x40, 11);
        let level = if dec.data.len() > 0x8C { dec.data[0x8C] as u32 } else { 1 };
        let cur_hp = if dec.data.len() > 0x8F { read_u16_le(&dec.data, 0x8E) } else { 0 };
        let max_hp = if dec.data.len() > 0x91 { read_u16_le(&dec.data, 0x90) } else { 0 };
        let tid = read_u16_le(pokemon_data, 4);
        let sid = read_u16_le(pokemon_data, 6);
        let xor_shiny = ((dec.pid >> 16) ^ (dec.pid & 0xFFFF) ^ tid as u32 ^ sid as u32) & 0xFFFF;
        let is_shiny = xor_shiny < 16;
        if species_id == 0 || species_id > 1025 {
            logger.debug("Gen5", &format!("  PK5 #{}: invalid species {}, skipping", i + 1, species_id));
            continue;
        }
        let valid_level = (1..=100).contains(&level);
        let valid_hp = cur_hp > 0 && max_hp > 0 && cur_hp <= max_hp && max_hp <= 999;
        logger.info(
            "Gen5",
            &format!(
                "  PK5 #{}: species={} level={}{} HP={}/{}{} nickname=\"{}\" sv={} shiny={}",
                i + 1, species_id, level, if valid_level { "" } else { "(?)" }, cur_hp, max_hp, if valid_hp { "" } else { "(?)" }, nickname, dec.sv, is_shiny
            ),
        );
        pokemon.push(basic_mon(
            species_id,
            &nickname,
            is_shiny,
            !nickname.is_empty(),
            if valid_level { level } else { 1 },
            json!(0),
        ));
    }
    pokemon
}

fn scan_for_gen5_team(buffer: &[u8], logger: &Logger) -> Vec<Value> {
    logger.info("Gen5", "Starting full scan for party data...");
    if buffer.len() < 0x20 {
        return Vec::new();
    }
    let limit = buffer.len().saturating_sub(0x20).min(0x80000);
    for offset in 0..limit {
        let count = buffer[offset] as usize;
        if !(1..=6).contains(&count) {
            continue;
        }
        let species_list_off = offset + 1;
        if species_list_off + count * 2 > buffer.len() {
            continue;
        }
        let mut valid = true;
        let mut ids = Vec::with_capacity(count);
        for i in 0..count {
            let sid = read_u16_le(buffer, species_list_off + i * 2);
            if sid == 0 || sid > 1025 {
                valid = false;
                break;
            }
            ids.push(sid);
        }
        if !valid || ids.is_empty() {
            continue;
        }
        if count < 6 {
            let after = read_u16_le(buffer, species_list_off + count * 2);
            if after != 0 {
                continue;
            }
        }
        if offset > 0 && buffer[offset - 1] != 0 {
            continue;
        }
        let pk5_start = species_list_off + count * 2;
        let aligned_start = (pk5_start + 3) & !3;
        let mut structure_valid = true;
        for i in 0..count {
            let p_off = aligned_start + i * 0xDC;
            if p_off + 0xDC > buffer.len() {
                structure_valid = false;
                break;
            }
            let dec = decrypt_pk5(&buffer[p_off..p_off + 0xDC]);
            let pk_species = read_u16_le(&dec.decrypted, 0);
            let level = if dec.data.len() > 0x8C { dec.data[0x8C] as u32 } else { 0 };
            let cur_hp = if dec.data.len() > 0x8F { read_u16_le(&dec.data, 0x8E) } else { 0 };
            let max_hp = if dec.data.len() > 0x91 { read_u16_le(&dec.data, 0x90) } else { 0 };
            if pk_species != ids[i] {
                structure_valid = false;
                break;
            }
            if !(1..=100).contains(&level) {
                structure_valid = false;
                break;
            }
            if cur_hp == 0 || max_hp == 0 || cur_hp > max_hp || max_hp > 999 {
                structure_valid = false;
                break;
            }
        }
        if !structure_valid {
            continue;
        }
        logger.info(
            "Gen5",
            &format!(
                "Scan found party at 0x{:x}: count={} species=[{}]",
                offset,
                count,
                ids.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(",")
            ),
        );
        return ids
            .iter()
            .map(|sid| basic_mon(*sid, "", false, false, 1, json!(0)))
            .collect();
    }
    logger.error("Gen5", "No party found anywhere in save file");
    Vec::new()
}

fn parse_gen5(buffer: &[u8], logger: &Logger) -> Vec<Value> {
    logger.info("Gen5", &format!("parseGen5: buffer={} bytes", buffer.len()));
    if buffer.len() < 0x10000 {
        logger.error("Gen5", &format!("Buffer too small: {} bytes (need >=0x10000)", buffer.len()));
        return Vec::new();
    }
    let candidates: [(usize, &str); 2] = [
        (0x18E00, "Block A party (0x18E00)"),
        (0x24000 + 0x18E00, "Block B party (0x3CE00)"),
    ];
    for (offset, label) in candidates {
        if offset + 0x534 > buffer.len() {
            continue;
        }
        let party_count = read_u32_le(buffer, offset + 4) as usize;
        logger.info("Gen5", &format!("{}: party_count_u32={}", label, party_count));
        if party_count == 0 {
            logger.info("Gen5", &format!("Party count is 0 at {}, party is empty", label));
            return Vec::new();
        }
        if !(1..=6).contains(&party_count) {
            continue;
        }
        let result = read_gen5_party_pk5(buffer, offset + 8, party_count, logger);
        if !result.is_empty() {
            logger.info(
                "Gen5",
                &format!(
                    "FOUND party at {}: {}",
                    label,
                    result
                        .iter()
                        .map(|p| format!(
                            "{}({})",
                            p.get("speciesId").and_then(|v| v.as_i64()).unwrap_or(0),
                            p.get("nickname").and_then(|v| v.as_str()).unwrap_or("")
                        ))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            );
            return result;
        }
    }
    logger.info("Gen5", "Primary offsets failed, trying alternative scan...");
    scan_for_gen5_team(buffer, logger)
}

// ==================== GEN 6 / 7 ====================
fn find_3ds_party_candidates(buffer: &[u8], _gen: u8) -> Vec<usize> {
    let mut candidates: Vec<usize> = Vec::new();
    if buffer.len() > 8 {
        let mut offset = 0usize;
        while offset < buffer.len() - 8 {
            if read_u32_le(buffer, offset) == 0x42454546 {
                candidates.push(offset + 0x08);
            }
            offset += 4;
        }
    }
    for o in [0x0800usize, 0x1000, 0x2000, 0x4000, 0x8000, 0x0000] {
        if !candidates.contains(&o) {
            candidates.push(o);
        }
    }
    candidates
}

fn read_3ds_party_at(buffer: &[u8], offset: usize, pokemon_size: usize, max_species: u16) -> Vec<Value> {
    if offset + 0x100 > buffer.len() {
        return Vec::new();
    }
    let party_count = buffer[offset] as usize;
    if !(1..=6).contains(&party_count) {
        return Vec::new();
    }
    let mut species_ids = Vec::with_capacity(party_count);
    for i in 0..party_count {
        let sid = read_u16_le(buffer, offset + 8 + i * 2);
        if sid == 0 || sid > max_species {
            return Vec::new();
        }
        species_ids.push(sid);
    }
    let mut pokemon = Vec::new();
    for i in 0..party_count {
        let species_id = species_ids[i];
        let pokemon_offset = offset + 8 + (party_count * 2) + (i * pokemon_size);
        if pokemon_offset + pokemon_size > buffer.len() {
            continue;
        }
        let data = &buffer[pokemon_offset..pokemon_offset + pokemon_size];
        let pid = read_u32_le(data, 0x00);
        let species_check = read_u16_le(data, 0x08);
        let nickname = read_nds_string(data, 0x40, 12);
        if species_check != species_id {
            continue;
        }
        if species_check == 0 || species_check > max_species {
            continue;
        }
        let level = if data.len() > 0x88 { data[0x88] as u32 } else { 0 };
        if !(1..=100).contains(&level) {
            continue;
        }
        let cur_hp = if data.len() > 0x8A { read_u16_le(data, 0x8A) } else { 0 };
        let max_hp = if data.len() > 0x8C { read_u16_le(data, 0x8C) } else { 0 };
        if cur_hp == 0 || max_hp == 0 || cur_hp > max_hp || max_hp > 999 {
            continue;
        }
        let lv = if level == 0 { 1 } else { level.max(1).min(100) };
        pokemon.push(basic_mon(
            species_id,
            &nickname,
            is_shiny_std(pid, data),
            !nickname.is_empty(),
            lv,
            json!((pid >> 0xD) & 0x1F),
        ));
    }
    pokemon
}

fn parse_gen6(buffer: &[u8], logger: &Logger) -> Vec<Value> {
    if buffer.len() < 0x10000 {
        return Vec::new();
    }
    for c in find_3ds_party_candidates(buffer, 6) {
        let result = read_3ds_party_at(buffer, c, 260, 649);
        if !result.is_empty() {
            return result;
        }
    }
    let _ = logger;
    Vec::new()
}

fn parse_gen7(buffer: &[u8], logger: &Logger) -> Vec<Value> {
    if buffer.len() < 0x10000 {
        return Vec::new();
    }
    for c in find_3ds_party_candidates(buffer, 7) {
        let result = read_3ds_party_at(buffer, c, 260, 809);
        if !result.is_empty() {
            return result;
        }
    }
    let _ = logger;
    Vec::new()
}

// ==================== GEN 8 ====================
fn calc_level_gen8(exp: u32, _species_id: u16) -> u32 {
    if exp == 0 {
        return 1;
    }
    let level = (exp as f64).cbrt().round() as i64;
    level.max(1).min(100) as u32
}

fn parse_gen8_swsh(buffer: &[u8], format: Option<&str>, logger: &Logger) -> Vec<Value> {
    logger.info(
        "SwSh",
        &format!("parseGen8SwSh: buffer={} bytes, format={}", buffer.len(), format.unwrap_or("pk8")),
    );
    if !swish_crypto::is_valid(buffer) {
        logger.error("SwSh", "Invalid SwishCrypto hash");
        return Vec::new();
    }
    let blocks = swish_crypto::decrypt(buffer);
    logger.info("SwSh", &format!("Parsed {} SCBlocks", blocks.len()));
    let party = match swish_crypto::get_party(&blocks, format) {
        Some(p) if !p.pokemon.is_empty() => p,
        _ => {
            logger.error("SwSh", "No party data found");
            return Vec::new();
        }
    };
    logger.info("SwSh", &format!("Party count: {}, format: {}", party.party_count, party.format));
    let is_pa8 = party.format == "pa8";
    let mut result = Vec::new();
    for (i, decrypted) in party.pokemon.iter().enumerate() {
        let species_id = read_u16_le(decrypted, 0x08);
        if species_id == 0 || species_id > 1025 {
            logger.debug("SwSh", &format!("P{}: Invalid species {}, skipping", i + 1, species_id));
            continue;
        }
        let held_item = read_u16_le(decrypted, 0x0A);
        let exp = read_u32_le(decrypted, 0x10);
        let alt_form = read_u16_le(decrypted, 0x16);
        let pid = read_u32_le(decrypted, 0x1C);
        let nick_offset = if is_pa8 { 0x60 } else { 0x58 };
        let ot_offset = if is_pa8 { 0x110 } else { 0xF8 };
        let mut nickname = String::new();
        let mut j = nick_offset;
        while j < nick_offset + 24 {
            let ch = read_u16_le(decrypted, j);
            if ch == 0 {
                break;
            }
            if let Some(c) = char::from_u32(ch as u32) {
                nickname.push(c);
            }
            j += 2;
        }
        let mut ot_name = String::new();
        let mut j = ot_offset;
        while j < ot_offset + 24 {
            let ch = read_u16_le(decrypted, j);
            if ch == 0 {
                break;
            }
            if let Some(c) = char::from_u32(ch as u32) {
                ot_name.push(c);
            }
            j += 2;
        }
        let mut level: u32 = 1;
        if is_pa8 {
            let l = read_u8(decrypted, 0x92);
            level = if l == 0 { 1 } else { l as u32 };
        } else if decrypted.len() > 0x148 {
            let l = decrypted[0x148];
            level = if l == 0 { 1 } else { l as u32 };
        }
        if level <= 1 && exp > 0 {
            level = calc_level_gen8(exp, species_id);
        }
        let form = regional_form(species_id, alt_form as u8).unwrap_or("");
        let tid = read_u16_le(decrypted, 0x0C);
        let sid = read_u16_le(decrypted, 0x0E);
        let xor_shiny = (((pid >> 16) ^ (pid & 0xFFFF)) ^ (tid as u32 ^ sid as u32)) & 0xFFFF;
        let is_shiny = pid != 0 && xor_shiny < 16;
        let pokemon = json!({
            "speciesId": species_id,
            "nickname": nickname,
            "level": level,
            "isShiny": is_shiny,
            "form": form,
            "pid": pid,
            "tid": tid,
            "sid": sid,
            "heldItem": held_item,
            "otName": ot_name,
        });
        logger.info(
            "SwSh",
            &format!(
                "P{}: species={} nickname=\"{}\" level={} shiny={} form={}",
                i + 1, species_id, nickname, level, is_shiny, form
            ),
        );
        result.push(pokemon);
    }
    result
}

fn decrypt_pb8(raw: &[u8]) -> Vec<u8> {
    const SIZE_8STORED: usize = 0x148;
    const SIZE_8PARTY: usize = 0x158;
    let mut data = raw.to_vec();
    let pv = read_u32_le(&data, 0);
    let sv = (pv >> 13) & 31;
    let mut seed = pv;
    let mut i = 8usize;
    while i < SIZE_8STORED {
        seed = 0x41C64E6D_u32.wrapping_mul(seed).wrapping_add(0x6073);
        data[i] ^= ((seed >> 16) & 0xFF) as u8;
        data[i + 1] ^= ((seed >> 24) & 0xFF) as u8;
        i += 2;
    }
    seed = pv;
    let mut i = SIZE_8STORED;
    while i < SIZE_8PARTY {
        seed = 0x41C64E6D_u32.wrapping_mul(seed).wrapping_add(0x6073);
        data[i] ^= ((seed >> 16) & 0xFF) as u8;
        data[i + 1] ^= ((seed >> 24) & 0xFF) as u8;
        i += 2;
    }
    bdsp_shuffle_blocks(&mut data[8..SIZE_8STORED], sv as usize);
    data
}

fn bdsp_shuffle_blocks(data: &mut [u8], sv: usize) {
    if sv == 0 {
        return;
    }
    const BLOCK_SIZE: usize = 80;
    let src = [
        BDSP_BLOCK_POSITION[sv * 4],
        BDSP_BLOCK_POSITION[sv * 4 + 1],
        BDSP_BLOCK_POSITION[sv * 4 + 2],
        BDSP_BLOCK_POSITION[sv * 4 + 3],
    ];
    if src[0] == 0 && src[1] == 1 && src[2] == 2 && src[3] == 3 {
        return;
    }
    let original = data.to_vec();
    for i in 0..4 {
        let s = src[i] * BLOCK_SIZE;
        data[i * BLOCK_SIZE..(i + 1) * BLOCK_SIZE].copy_from_slice(&original[s..s + BLOCK_SIZE]);
    }
}

fn read_pb8_string(buffer: &[u8], offset: usize, max_chars: usize) -> String {
    let mut out = String::new();
    let mut j = 0usize;
    while j < max_chars {
        let ch = read_u16_le(buffer, offset + j);
        if ch == 0 || ch == 0xFFFF {
            break;
        }
        if (0x0020..=0x007E).contains(&ch) {
            out.push(char::from_u32(ch as u32).unwrap());
        } else if (0xFF01..=0xFF5E).contains(&ch) {
            out.push(char::from_u32((ch - 0xFEE0) as u32).unwrap());
        } else if let Some(c) = char::from_u32(ch as u32) {
            out.push(c);
        }
        j += 2;
    }
    out.trim().to_string()
}

fn parse_gen8_bdsp(buffer: &[u8], logger: &Logger) -> Vec<Value> {
    logger.info("BDSP", &format!("parseGen8BDSP: buffer={} bytes", buffer.len()));
    const PARTY_OFFSET: usize = 0x14098;
    const COUNT_OFFSET: usize = 0x148A8;
    const SIZE_8STORED: usize = 0x148;
    const SIZE_8PARTY: usize = 0x158;
    if buffer.len() < COUNT_OFFSET + 1 {
        logger.error("BDSP", &format!("Buffer too small for BDSP save: {} bytes", buffer.len()));
        return Vec::new();
    }
    let party_count = buffer[COUNT_OFFSET] as usize;
    logger.info("BDSP", &format!("Party count at 0x{:x}: {}", COUNT_OFFSET, party_count));
    if !(1..=6).contains(&party_count) {
        if party_count == 0 {
            logger.info("BDSP", "Party count is 0, party is empty");
        } else {
            logger.error("BDSP", &format!("Invalid party count: {}", party_count));
        }
        return Vec::new();
    }
    let mut pokemon = Vec::new();
    for i in 0..party_count {
        let off = PARTY_OFFSET + i * SIZE_8PARTY;
        if off + SIZE_8PARTY > buffer.len() {
            logger.error("BDSP", &format!("P{}: offset 0x{:x} exceeds buffer size", i + 1, off));
            continue;
        }
        let raw = &buffer[off..off + SIZE_8PARTY];
        let dec = decrypt_pb8(raw);
        let pv = read_u32_le(&dec, 0x00);
        let sv = (pv >> 13) & 31;
        let species_id = read_u16_le(&dec, 0x08);
        let pid = read_u32_le(&dec, 0x1C);
        let tid = read_u16_le(&dec, 0x04);
        let sid = read_u16_le(&dec, 0x06);
        let form_byte = read_u8(&dec, 0x24);
        let nickname = read_pb8_string(&dec, 0x58, 26);
        let ot = read_pb8_string(&dec, 0xF8, 26);
        let level = read_u8(&dec, SIZE_8STORED) as u32;
        let level = if level == 0 { 1 } else { level };
        let xor_shiny = ((pid >> 16) ^ (pid & 0xFFFF) ^ tid as u32 ^ sid as u32) & 0xFFFF;
        let is_shiny = xor_shiny < 16;
        if species_id == 0 || species_id > 1025 {
            logger.warn("BDSP", &format!("P{}: invalid species {}, skipping", i + 1, species_id));
            continue;
        }
        let form_suffix = regional_form(species_id, form_byte).unwrap_or("");
        logger.info(
            "BDSP",
            &format!(
                "P{}: species={} pid=0x{:08x} sv={} formByte={} form=\"{}\" level={} nick=\"{}\" ot=\"{}\" shiny={}",
                i + 1, species_id, pid, sv, form_byte, form_suffix, level, nickname, ot, is_shiny
            ),
        );
        pokemon.push(basic_mon(
            species_id,
            &nickname,
            is_shiny,
            !nickname.is_empty(),
            level.max(1).min(100),
            json!(form_suffix),
        ));
    }
    pokemon
}

fn parse_single_pk8(buffer: &[u8]) -> Vec<Value> {
    if buffer.len() < 0x80 {
        return Vec::new();
    }
    let data = if buffer.len() == 260 { &buffer[..232] } else { buffer };
    let species_id = read_u16_le(data, 0x08);
    let pid = read_u32_le(data, 0x00);
    let level = read_u16_le(data, 0x36) as u32;
    let mut nickname = String::new();
    let nick_end = 0x58usize.min(data.len());
    let mut j = 0x40usize;
    while j + 1 < nick_end {
        let ch = read_u16_le(data, j);
        if ch == 0 || ch == 0xFFFF {
            break;
        }
        if (0x0020..=0x007E).contains(&ch) {
            nickname.push(char::from_u32(ch as u32).unwrap());
        } else if (0xFF01..=0xFF5E).contains(&ch) {
            nickname.push(char::from_u32((ch - 0xFEE0) as u32).unwrap());
        }
        j += 2;
    }
    if species_id == 0 || species_id > 898 {
        return Vec::new();
    }
    let lv = if level == 0 { 1 } else { level };
    vec![basic_mon(
        species_id,
        &nickname,
        is_shiny_std(pid, data),
        !nickname.is_empty(),
        lv.max(1).min(100),
        json!((pid >> 0xD) & 0x1F),
    )]
}

fn parse_single_pk9(buffer: &[u8]) -> Vec<Value> {
    if buffer.len() < 0x80 {
        return Vec::new();
    }
    let data = if buffer.len() == 260 { &buffer[..232] } else { buffer };
    let species_id = read_u16_le(data, 0x08);
    let pid = read_u32_le(data, 0x00);
    let level = read_u16_le(data, 0x36) as u32;
    let nickname = read_nds_string(data, 0x3E, 12);
    if species_id == 0 || species_id > 1025 {
        return Vec::new();
    }
    let lv = if level == 0 { 1 } else { level };
    vec![basic_mon(
        species_id,
        &nickname,
        is_shiny_std(pid, data),
        !nickname.is_empty(),
        lv.max(1).min(100),
        json!((pid >> 0xD) & 0x1F),
    )]
}

fn parse_gen8(buffer: &[u8], game_info: &Value, logger: &Logger) -> Vec<Value> {
    if buffer.len() < 0x10000 {
        return Vec::new();
    }
    let save_type = game_info.get("saveType").and_then(|v| v.as_str()).unwrap_or("");
    match save_type {
        "gen8bdsp" => return parse_gen8_bdsp(buffer, logger),
        "gen8swsh" => return parse_gen8_swsh(buffer, None, logger),
        "gen8pla" => return parse_gen8_swsh(buffer, Some("pa8"), logger),
        _ => {}
    }
    if swish_crypto::is_valid(buffer) {
        logger.info("Parser", "SwishCrypto hash valid, parsing as Sw/Sh save");
        return parse_gen8_swsh(buffer, None, logger);
    }
    if buffer.len() == 260 || buffer.len() == 232 {
        return parse_single_pk8(buffer);
    }
    for c in find_switch_party_candidates(buffer, 8) {
        let result = read_switch_party_at(buffer, c, 260, 898);
        if !result.is_empty() {
            return result;
        }
    }
    Vec::new()
}

// ==================== GEN 9 ====================
fn find_switch_party_candidates(buffer: &[u8], _gen: u8) -> Vec<usize> {
    let mut candidates: Vec<usize> = Vec::new();
    if buffer.len() > 8 {
        let limit = buffer.len().saturating_sub(8).min(0x100000);
        let mut offset = 0usize;
        while offset < limit {
            let val = read_u32_le(buffer, offset);
            if val == 0x0102 || val == 0x0103 {
                candidates.push(offset + 0x08);
            }
            offset += 4;
        }
    }
    for o in [0x0000usize, 0x1000, 0x2000, 0x4000, 0x8000, 0x10000, 0x18E00] {
        if !candidates.contains(&o) {
            candidates.push(o);
        }
    }
    candidates
}

fn read_switch_party_at(buffer: &[u8], offset: usize, pokemon_size: usize, max_species: u16) -> Vec<Value> {
    if offset + 0x100 > buffer.len() {
        return Vec::new();
    }
    let party_count = buffer[offset] as usize;
    if !(1..=6).contains(&party_count) {
        return Vec::new();
    }
    let mut species_ids = Vec::with_capacity(party_count);
    for i in 0..party_count {
        let sid = read_u16_le(buffer, offset + 8 + i * 2);
        if sid == 0 || sid > max_species {
            return Vec::new();
        }
        species_ids.push(sid);
    }
    let mut pokemon = Vec::new();
    for i in 0..party_count {
        let species_id = species_ids[i];
        let pokemon_offset = offset + 8 + (party_count * 2) + i * pokemon_size;
        if pokemon_offset + pokemon_size > buffer.len() {
            continue;
        }
        let data = &buffer[pokemon_offset..pokemon_offset + pokemon_size];
        let pid = read_u32_le(data, 0x00);
        let species_check = read_u16_le(data, 0x08);
        if species_check != species_id {
            continue;
        }
        let mut nickname = String::new();
        let nick_end = 0x58usize.min(data.len());
        let mut j = 0x40usize;
        while j + 1 < nick_end {
            let ch = read_u16_le(data, j);
            if ch == 0 || ch == 0xFFFF {
                break;
            }
            if (0x0020..=0x007E).contains(&ch) {
                nickname.push(char::from_u32(ch as u32).unwrap());
            } else if (0xFF01..=0xFF5E).contains(&ch) {
                nickname.push(char::from_u32((ch - 0xFEE0) as u32).unwrap());
            }
            j += 2;
        }
        let level = if data.len() > 0x88 {
            data[0x88] as u32
        } else if data.len() > 0x36 {
            read_u16_le(data, 0x36) as u32
        } else {
            0
        };
        if !(1..=100).contains(&level) {
            continue;
        }
        let cur_hp = if data.len() > 0x8A { read_u16_le(data, 0x8A) } else { 0 };
        let max_hp = if data.len() > 0x8C { read_u16_le(data, 0x8C) } else { 0 };
        if cur_hp == 0 || max_hp == 0 || cur_hp > max_hp || max_hp > 999 {
            continue;
        }
        let lv = if level == 0 { 1 } else { level.max(1).min(100) };
        pokemon.push(basic_mon(
            species_id,
            &nickname,
            is_shiny_std(pid, data),
            !nickname.is_empty(),
            lv,
            json!((pid >> 0xD) & 0x1F),
        ));
    }
    pokemon
}

fn parse_gen9(buffer: &[u8], game_info: &Value, logger: &Logger) -> Vec<Value> {
    if buffer.len() < 0x10000 {
        return Vec::new();
    }
    if game_info.get("saveType").and_then(|v| v.as_str()) == Some("gen9za") {
        return parse_gen8_swsh(buffer, Some("pa9"), logger);
    }
    if buffer.len() == 260 || buffer.len() == 232 {
        return parse_single_pk9(buffer);
    }
    for c in find_switch_party_candidates(buffer, 9) {
        let result = read_switch_party_at(buffer, c, 260, 1025);
        if !result.is_empty() {
            return result;
        }
    }
    Vec::new()
}

// ==================== COMMON HELPERS ====================
fn is_shiny_std(pid: u32, data: &[u8]) -> bool {
    let trainer_id = read_u16_le(data, 0x04) as u32;
    let secret_id = read_u16_le(data, 0x06) as u32;
    let high_pid = (pid >> 16) & 0xFFFF;
    let low_pid = pid & 0xFFFF;
    (high_pid ^ low_pid ^ trainer_id ^ secret_id) < 16
}

pub fn read_gen4_string(buffer: &[u8], offset: usize, max_chars: usize) -> String {
    let mut out = String::new();
    for i in 0..max_chars {
        let val = read_u16_le(buffer, offset + i * 2);
        if val == 0xFFFF || val == 0x0000 {
            break;
        }
        let idx = val as usize;
        if idx < GEN4_CHAR_TABLE.len() && GEN4_CHAR_TABLE[idx] != "\0" {
            out.push_str(GEN4_CHAR_TABLE[idx]);
        } else if (0x0121..=0x013A).contains(&val) {
            out.push(char::from_u32(0x30 + (val as u32 - 0x0121)).unwrap());
        } else if (0x0141..=0x015A).contains(&val) {
            out.push(char::from_u32(0x61 + (val as u32 - 0x0141)).unwrap());
        } else if (0x0130..=0x0149).contains(&val) {
            out.push(char::from_u32(0x41 + (val as u32 - 0x0130)).unwrap());
        } else {
            out.push('?');
        }
    }
    out.trim().to_string()
}

pub fn read_gen1_string(buffer: &[u8], offset: usize, length: usize) -> String {
    let mut out = String::new();
    for i in 0..length {
        let c = read_u8(buffer, offset + i);
        if c == 0x50 || c == 0xFF || c == 0x00 {
            break;
        }
        if (0x80..=0x99).contains(&c) {
            out.push(char::from_u32(0x41 + (c as u32 - 0x80)).unwrap());
        } else if c == 0x7D {
            out.push(' ');
        } else if (0xA1..=0xFA).contains(&c) {
            out.push(char::from_u32(0x21 + (c as u32 - 0xA1)).unwrap());
        } else if (0x61..=0x7A).contains(&c) || (0x30..=0x39).contains(&c) {
            out.push(c as char);
        } else if (0x01..=0x1A).contains(&c) {
            out.push(char::from_u32(0x41 + (c as u32 - 1)).unwrap());
        } else {
            out.push('?');
        }
    }
    out.trim().to_string()
}

pub fn read_gen3_string(buffer: &[u8], offset: usize, length: usize) -> String {
    let mut out = String::new();
    for i in 0..length {
        let ch = read_u8(buffer, offset + i);
        if ch == 0xFF || ch == 0x00 {
            break;
        }
        if (0xBB..=0xD4).contains(&ch) {
            out.push(char::from_u32(0x41 + (ch as u32 - 0xBB)).unwrap());
        } else if (0xD5..=0xEE).contains(&ch) {
            out.push(char::from_u32(0x61 + (ch as u32 - 0xD5)).unwrap());
        } else if (0xA1..=0xAA).contains(&ch) {
            out.push(char::from_u32(0x30 + (ch as u32 - 0xA1)).unwrap());
        } else if ch == 0xAB {
            out.push('!');
        } else if ch == 0xAC {
            out.push('?');
        } else if ch == 0xAD {
            out.push('.');
        } else if ch == 0xAE {
            out.push('-');
        } else if ch == 0xB8 {
            out.push(',');
        } else if ch == 0xBA {
            out.push('/');
        } else if ch == 0xB4 {
            out.push('\'');
        } else if ch == 0x3F {
            out.push(' ');
        } else if (0x01..=0x1A).contains(&ch) {
            out.push(char::from_u32(0x41 + (ch as u32 - 1)).unwrap());
        } else if (0x1B..=0x34).contains(&ch) {
            out.push(char::from_u32(0x61 + (ch as u32 - 0x1B)).unwrap());
        } else if (0x35..=0x3E).contains(&ch) {
            out.push(char::from_u32(0x30 + (ch as u32 - 0x35)).unwrap());
        } else if (0x20..=0x7E).contains(&ch) {
            out.push(ch as char);
        }
    }
    out.trim_end().to_string()
}

pub fn read_nds_string(buffer: &[u8], offset: usize, length: usize) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    while i < length {
        let c = read_u8(buffer, offset + i) as u16 | ((read_u8(buffer, offset + i + 1) as u16) << 8);
        if c == 0xFFFF || c == 0x0000 {
            break;
        }
        if (0x0001..=0x001A).contains(&c) {
            out.push(char::from_u32(0x41 + (c as u32 - 1)).unwrap());
        } else if (0x0030..=0x0039).contains(&c) {
            out.push(char::from_u32(c as u32).unwrap());
        } else if (0x0020..=0x007E).contains(&c) {
            out.push(char::from_u32(c as u32).unwrap());
        } else if (0xFF01..=0xFF5E).contains(&c) {
            out.push(char::from_u32((c as u32) - 0xFEE0).unwrap());
        } else {
            out.push('?');
        }
        i += 2;
    }
    out.trim().to_string()
}
