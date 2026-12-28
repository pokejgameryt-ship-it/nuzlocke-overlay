//! SwishCrypto - Sw/Sh / PLA / Z-A save decryption, ported 1:1 from src/swish-crypto.js
//! (which follows PKHeX's implementation).

use crate::util::{read_u16_le, read_u32_le, write_u16_le};
use sha2::{Digest, Sha256};

const STATIC_XORPAD: [u8; 128] = [
    0xA0, 0x92, 0xD1, 0x06, 0x07, 0xDB, 0x32, 0xA1, 0xAE, 0x01, 0xF5, 0xC5, 0x1E, 0x84, 0x4F, 0xE3,
    0x53, 0xCA, 0x37, 0xF4, 0xA7, 0xB0, 0x4D, 0xA0, 0x18, 0xB7, 0xC2, 0x97, 0xDA, 0x5F, 0x53, 0x2B,
    0x75, 0xFA, 0x48, 0x16, 0xF8, 0xD4, 0x8A, 0x6F, 0x61, 0x05, 0xF4, 0xE2, 0xFD, 0x04, 0xB5, 0xA3,
    0x0F, 0xFC, 0x44, 0x92, 0xCB, 0x32, 0xE6, 0x1B, 0xB9, 0xB1, 0x2E, 0x01, 0xB0, 0x56, 0x53, 0x36,
    0xD2, 0xD1, 0x50, 0x3D, 0xDE, 0x5B, 0x2E, 0x0E, 0x52, 0xFD, 0xDF, 0x2F, 0x7B, 0xCA, 0x63, 0x50,
    0xA4, 0x67, 0x5D, 0x23, 0x17, 0xC0, 0x52, 0xE1, 0xA6, 0x30, 0x7C, 0x2B, 0xB6, 0x70, 0x36, 0x5B,
    0x2A, 0x27, 0x69, 0x33, 0xF5, 0x63, 0x7B, 0x36, 0x3F, 0x26, 0x9B, 0xA3, 0xED, 0x7A, 0x53, 0x00,
    0xA4, 0x48, 0xB3, 0x50, 0x9E, 0x14, 0xA0, 0x52, 0xDE, 0x7E, 0x10, 0x2B, 0x1B, 0x77, 0x6E, 0x00,
];

const INTRO_HASH_BYTES: [u8; 64] = [
    0x9E, 0xC9, 0x9C, 0xD7, 0x0E, 0xD3, 0x3C, 0x44, 0xFB, 0x93, 0x03, 0xDC, 0xEB, 0x39, 0xB4, 0x2A,
    0x19, 0x47, 0xE9, 0x63, 0x4B, 0xA2, 0x33, 0x44, 0x16, 0xBF, 0x82, 0xA2, 0xBA, 0x63, 0x55, 0xB6,
    0x3D, 0x9D, 0xF2, 0x4B, 0x5F, 0x7B, 0x6A, 0xB2, 0x62, 0x1D, 0xC2, 0x1B, 0x68, 0xE5, 0xC8, 0xB5,
    0x3A, 0x05, 0x90, 0x00, 0xE8, 0xA8, 0x10, 0x3D, 0xE2, 0xEC, 0xF0, 0x0C, 0xB2, 0xED, 0x4F, 0x6D,
];

const OUTRO_HASH_BYTES: [u8; 64] = [
    0xD6, 0xC0, 0x1C, 0x59, 0x8B, 0xC8, 0xB8, 0xCB, 0x46, 0xE1, 0x53, 0xFC, 0x82, 0x8C, 0x75, 0x75,
    0x13, 0xE0, 0x45, 0xDF, 0x32, 0x69, 0x3C, 0x75, 0xF0, 0x59, 0xF8, 0xD9, 0xA2, 0x5F, 0xB2, 0x17,
    0xE0, 0x80, 0x52, 0xDB, 0xEA, 0x89, 0x73, 0x99, 0x75, 0x79, 0xAF, 0xCB, 0x2E, 0x80, 0x07, 0xE6,
    0xF1, 0x26, 0xE0, 0x03, 0x0A, 0xE6, 0x6F, 0xF6, 0x41, 0xBF, 0x7E, 0x59, 0xC2, 0xAE, 0x55, 0xFD,
];

// SCTypeCode enum
const SC_BOOL1: u8 = 1;
const SC_BOOL2: u8 = 2;
const SC_BOOL3: u8 = 3;
const SC_OBJECT: u8 = 4;
const SC_ARRAY: u8 = 5;
const SC_BYTE: u8 = 8;
const SC_UINT16: u8 = 9;
const SC_UINT32: u8 = 10;
const SC_UINT64: u8 = 11;
const SC_SBYTE: u8 = 12;
const SC_INT16: u8 = 13;
const SC_INT32: u8 = 14;
const SC_INT64: u8 = 15;
const SC_SINGLE: u8 = 16;
const SC_DOUBLE: u8 = 17;

fn sc_type_size(t: u8) -> usize {
    match t {
        SC_BYTE | SC_SBYTE | SC_BOOL3 => 1,
        SC_UINT16 | SC_INT16 => 2,
        SC_UINT32 | SC_INT32 | SC_SINGLE => 4,
        SC_UINT64 | SC_INT64 | SC_DOUBLE => 8,
        _ => 0,
    }
}

// ============================================================
// SCXorShift32 PRNG (EXACT match to PKHeX)
// ============================================================
struct ScXorShift32 {
    counter: u32,
    state: u32,
}

impl ScXorShift32 {
    fn xorshift_advance(mut state: u32) -> u32 {
        state = state ^ (state << 2);
        state = state ^ (state >> 15);
        state = state ^ (state << 13);
        state
    }

    fn pop_count32(x: u32) -> u32 {
        x.count_ones()
    }

    fn new(seed: u32) -> Self {
        let mut state = seed;
        let pop = Self::pop_count32(state);
        for _ in 0..pop {
            state = Self::xorshift_advance(state);
        }
        ScXorShift32 { counter: 0, state }
    }

    fn next(&mut self) -> u8 {
        let c = self.counter;
        let result = ((self.state >> (c * 8)) & 0xFF) as u8;
        if c == 3 {
            self.state = Self::xorshift_advance(self.state);
            self.counter = 0;
        } else {
            self.counter += 1;
        }
        result
    }

    fn next32(&mut self) -> u32 {
        let a = self.next() as u32;
        let b = self.next() as u32;
        let c = self.next() as u32;
        let d = self.next() as u32;
        a | (b << 8) | (c << 16) | (d << 24)
    }
}

fn crypt_static_xorpad_bytes(data: &mut [u8]) {
    let xp = &STATIC_XORPAD;
    let size = xp.len() - 1; // 127
    if data.is_empty() {
        return;
    }
    let mut iterations = (data.len() - 1) / size;
    let mut offset = 0usize;
    loop {
        let chunk_len = xp.len().min(data.len().saturating_sub(offset));
        for i in 0..chunk_len {
            data[offset + i] ^= xp[i];
        }
        offset += size;
        if iterations == 0 {
            break;
        }
        iterations -= 1;
        if iterations == 0 {
            break;
        }
    }
    if offset < data.len() {
        let remaining = data.len() - offset;
        for i in 0..remaining {
            data[offset + i] ^= xp[i];
        }
    }
}

fn compute_hash(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(INTRO_HASH_BYTES);
    h.update(data);
    h.update(OUTRO_HASH_BYTES);
    let out = h.finalize();
    let mut res = [0u8; 32];
    res.copy_from_slice(&out);
    res
}

fn is_hash_valid(data: &[u8]) -> bool {
    if data.len() < 32 {
        return false;
    }
    let payload = &data[..data.len() - 32];
    let computed = compute_hash(payload);
    let stored = &data[data.len() - 32..];
    computed[..] == stored[..]
}

#[derive(Clone, Debug)]
pub struct ScBlock {
    pub key: u32,
    pub block_type: u8,
    pub data: Vec<u8>,
    pub sub_type: u8,
    pub end_offset: usize,
}

fn read_block_from_offset(data: &[u8], key: u32, mut offset: usize) -> Result<ScBlock, ()> {
    let mut xk = ScXorShift32::new(key);
    if offset >= data.len() {
        return Err(());
    }
    let block_type = data[offset] ^ xk.next();
    offset += 1;
    let mut block = ScBlock {
        key,
        block_type,
        data: Vec::new(),
        sub_type: 0,
        end_offset: offset,
    };

    match block_type {
        SC_BOOL1 | SC_BOOL2 | SC_BOOL3 => {
            block.data = Vec::new();
        }
        SC_OBJECT => {
            if offset + 4 > data.len() {
                return Err(());
            }
            let num_bytes = read_u32_le(data, offset) ^ xk.next32();
            offset += 4;
            if num_bytes as usize > data.len() - offset {
                return Err(());
            }
            let n = num_bytes as usize;
            let mut arr = vec![0u8; n];
            for i in 0..n {
                arr[i] = data[offset + i] ^ xk.next();
            }
            offset += n;
            block.data = arr;
        }
        SC_ARRAY => {
            if offset + 4 > data.len() {
                return Err(());
            }
            let num_entries = read_u32_le(data, offset) ^ xk.next32();
            offset += 4;
            if offset >= data.len() {
                return Err(());
            }
            let sub_type = data[offset] ^ xk.next();
            offset += 1;
            let sub_size = sc_type_size(sub_type);
            let num_bytes = (num_entries as u64) * (sub_size as u64);
            if num_bytes as usize > data.len() - offset {
                return Err(());
            }
            let n = num_bytes as usize;
            let mut arr = vec![0u8; n];
            for i in 0..n {
                arr[i] = data[offset + i] ^ xk.next();
            }
            offset += n;
            block.data = arr;
            block.sub_type = sub_type;
        }
        _ => {
            if block_type < SC_BYTE {
                return Err(());
            }
            let n = sc_type_size(block_type);
            if n == 0 || offset + n > data.len() {
                return Err(());
            }
            let mut arr = vec![0u8; n];
            for i in 0..n {
                arr[i] = data[offset + i] ^ xk.next();
            }
            offset += n;
            block.data = arr;
        }
    }
    block.end_offset = offset;
    Ok(block)
}

fn read_blocks(data: &[u8]) -> Vec<ScBlock> {
    let mut result = Vec::new();
    let mut offset = 0usize;
    while offset + 4 < data.len() {
        let key = read_u32_le(data, offset);
        offset += 4;
        match read_block_from_offset(data, key, offset) {
            Ok(block) => {
                offset = block.end_offset;
                result.push(block);
            }
            Err(_) => break,
        }
    }
    result
}

// ============================================================
// PK8/PA8 Constants and Decryption
// ============================================================
const SIZE_8BLOCK: usize = 80;
const SIZE_8ABLOCK: usize = 88;
const BLOCK_COUNT: usize = 4;
const SIZE_8STORED: usize = 8 + (BLOCK_COUNT * SIZE_8BLOCK); // 0x148 = 328
const SIZE_8PARTY: usize = SIZE_8STORED + 0x10; // 0x158 = 344
const SIZE_8ASTORED: usize = 8 + (BLOCK_COUNT * SIZE_8ABLOCK); // 0x168 = 360
const SIZE_8APARTY: usize = SIZE_8ASTORED + 0x10; // 0x178 = 376

const BLOCK_POSITION: [u8; 128] = [
    0, 1, 2, 3, 0, 1, 3, 2, 0, 2, 1, 3, 0, 3, 1, 2,
    0, 2, 3, 1, 0, 3, 2, 1, 1, 0, 2, 3, 1, 0, 3, 2,
    2, 0, 1, 3, 3, 0, 1, 2, 2, 0, 3, 1, 3, 0, 2, 1,
    1, 2, 0, 3, 1, 3, 0, 2, 2, 1, 0, 3, 3, 1, 0, 2,
    2, 3, 0, 1, 3, 2, 0, 1, 1, 2, 3, 0, 1, 3, 2, 0,
    2, 1, 3, 0, 3, 1, 2, 0, 2, 3, 1, 0, 3, 2, 1, 0,
    0, 1, 2, 3, 0, 1, 3, 2, 0, 2, 1, 3, 0, 3, 1, 2,
    0, 2, 3, 1, 0, 3, 2, 1, 1, 0, 2, 3, 1, 0, 3, 2,
];

fn crypt_array(data: &mut [u8], mut seed: u32) {
    let mut i = 0usize;
    while i + 1 < data.len() {
        seed = 0x41C64E6D_u32
            .wrapping_mul(seed)
            .wrapping_add(0x6073);
        let xor16 = ((seed >> 16) & 0xFFFF) as u16;
        let val = read_u16_le(data, i);
        write_u16_le(data, i, val ^ xor16);
        i += 2;
    }
}

fn shuffle_blocks(data: &mut [u8], sv: u32, block_size: usize) {
    if sv == 0 {
        return;
    }
    let mut perm = [0usize, 1, 2, 3];
    let mut slot_of = [0usize, 1, 2, 3];
    let sv_idx = (sv as usize) * BLOCK_COUNT;
    let shuffle = [
        BLOCK_POSITION[sv_idx] as usize,
        BLOCK_POSITION[sv_idx + 1] as usize,
        BLOCK_POSITION[sv_idx + 2] as usize,
        BLOCK_POSITION[sv_idx + 3] as usize,
    ];

    for i in 0..(BLOCK_COUNT - 1) {
        let desired = shuffle[i];
        let j = slot_of[desired];
        if j == i {
            continue;
        }
        let offset_a = i * block_size;
        let offset_b = j * block_size;
        for k in 0..block_size {
            data.swap(offset_a + k, offset_b + k);
        }
        let block_at_i = perm[i];
        perm[j] = block_at_i;
        slot_of[block_at_i] = j;
    }
}

fn decrypt_pk8(raw: &[u8]) -> Vec<u8> {
    let mut data = raw.to_vec();
    if data.len() < 8 {
        return data;
    }
    let pv = read_u32_le(&data, 0);
    let sv = (pv >> 13) & 31;
    if data.len() >= SIZE_8STORED {
        crypt_array(&mut data[8..SIZE_8STORED], pv);
    }
    if data.len() > SIZE_8STORED {
        let end = SIZE_8PARTY.min(data.len());
        crypt_array(&mut data[SIZE_8STORED..end], pv);
    }
    if data.len() >= SIZE_8STORED {
        shuffle_blocks(&mut data[8..SIZE_8STORED], sv, SIZE_8BLOCK);
    }
    data
}

fn decrypt_pa8(raw: &[u8]) -> Vec<u8> {
    let mut data = raw.to_vec();
    if data.len() < 8 {
        return data;
    }
    let pv = read_u32_le(&data, 0);
    let sv = (pv >> 13) & 31;
    if data.len() >= SIZE_8ASTORED {
        crypt_array(&mut data[8..SIZE_8ASTORED], pv);
    }
    if data.len() > SIZE_8ASTORED {
        let end = SIZE_8APARTY.min(data.len());
        crypt_array(&mut data[SIZE_8ASTORED..end], pv);
    }
    if data.len() >= SIZE_8ASTORED {
        shuffle_blocks(&mut data[8..SIZE_8ASTORED], sv, SIZE_8ABLOCK);
    }
    data
}

pub const K_PARTY: u32 = 0x2985FE5D;
pub const K_PARTY_ZA: u32 = 0x3AA1A9AD;
pub const K_MY_STATUS: u32 = 0xF25C070E;

/// Check if data is a valid SwishCrypto-encrypted save
pub fn is_valid(data: &[u8]) -> bool {
    if data.len() < 64 {
        return false;
    }
    is_hash_valid(data)
}

/// Decrypt a SwishCrypto save and return SCBlocks
pub fn decrypt(data: &[u8]) -> Vec<ScBlock> {
    if data.len() <= 32 {
        return Vec::new();
    }
    let mut payload = data[..data.len() - 32].to_vec();
    crypt_static_xorpad_bytes(&mut payload);
    read_blocks(&payload)
}

pub struct Party {
    pub party_count: usize,
    pub pokemon: Vec<Vec<u8>>,
    pub format: &'static str,
}

/// Get party data from SCBlocks. `format`: Some("pa8") / Some("pa9") / None or Some("pk8").
pub fn get_party(blocks: &[ScBlock], format: Option<&str>) -> Option<Party> {
    // Match JS: find KParty first; if missing or not Object, try KPartyZA
    let party_block;
    let party1 = blocks.iter().find(|b| b.key == K_PARTY);
    let party_za = blocks.iter().find(|b| b.key == K_PARTY_ZA);

    let mut is_pa8 = false;
    let mut is_pa9 = false;

    if party1.is_none() || party1.map(|b| b.block_type != SC_OBJECT).unwrap_or(true) {
        if let Some(za) = party_za {
            if za.block_type == SC_OBJECT {
                party_block = Some(za);
                is_pa9 = true;
            } else {
                party_block = None;
            }
        } else {
            party_block = None;
        }
    } else {
        let p1 = party1.unwrap();
        party_block = Some(p1);
        is_pa8 = format == Some("pa8") || p1.data.len() == SIZE_8APARTY * 6 + 4;
        if is_pa8 {
            is_pa9 = false;
        }
    }

    let party_block = party_block?;
    let data = &party_block.data;

    if is_pa8 {
        let count_offset = 6 * SIZE_8APARTY;
        let mut party_count: usize = 0;
        if count_offset < data.len() {
            party_count = data[count_offset] as usize;
            if party_count == 0 && count_offset + 4 <= data.len() {
                party_count = read_u32_le(data, count_offset) as usize;
            }
        }
        let mut pokemon = Vec::new();
        for i in 0..party_count.min(6) {
            let offset = i * SIZE_8APARTY;
            if offset + SIZE_8APARTY > data.len() {
                break;
            }
            pokemon.push(decrypt_pa8(&data[offset..offset + SIZE_8APARTY]));
        }
        return Some(Party {
            party_count: party_count.min(6),
            pokemon,
            format: "pa8",
        });
    }

    if is_pa9 {
        const ZA_ENTRY_SIZE: usize = 0x1E0;
        let mut pokemon = Vec::new();
        for i in 0..6 {
            let offset = i * ZA_ENTRY_SIZE;
            if offset + SIZE_8PARTY > data.len() {
                break;
            }
            let decrypted = decrypt_pk8(&data[offset..offset + SIZE_8PARTY]);
            let species = read_u16_le(&decrypted, 0x08);
            if species > 0 && species <= 1025 {
                pokemon.push(decrypted);
            }
        }
        return Some(Party {
            party_count: pokemon.len(),
            pokemon,
            format: "pa9",
        });
    }

    // PK8 (Sw/Sh)
    let count_offset = 6 * SIZE_8PARTY;
    let mut party_count: usize = 0;
    if count_offset < data.len() {
        party_count = data[count_offset] as usize;
    }
    let mut pokemon = Vec::new();
    for i in 0..party_count.min(6) {
        let offset = i * SIZE_8PARTY;
        if offset + SIZE_8PARTY > data.len() {
            break;
        }
        pokemon.push(decrypt_pk8(&data[offset..offset + SIZE_8PARTY]));
    }
    Some(Party {
        party_count: party_count.min(6),
        pokemon,
        format: "pk8",
    })
}

pub fn decrypt_pk8_public(raw: &[u8]) -> Vec<u8> {
    decrypt_pk8(raw)
}

pub fn decrypt_pa8_public(raw: &[u8]) -> Vec<u8> {
    decrypt_pa8(raw)
}
