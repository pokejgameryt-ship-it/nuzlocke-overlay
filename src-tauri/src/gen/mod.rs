//! Generated data modules (see scripts/gen-rust-data.js).
pub mod bdsp_block_position;
pub mod form_suffix_map;
pub mod gen1_species_map;
pub mod gen3_block_positions;
pub mod gen4_char_table;
pub mod pk4_shuffle_positions;
pub mod pk5_shuffle_orders;
pub mod pokemon_data;
pub mod regional_forms;
pub mod rr_species_map;

/// JSON array with the 1170 species/form entries (src/species-list.js).
pub const SPECIES_LIST_JSON: &str = include_str!("species_list.json");
