//! Sprite engine: 1:1 port of src/sprite-scanner.js
//! (scanSprites / scanDir / resolveSprite / getPreviewSprite) with two additions:
//!  - lazy per-directory filename index (HashMap<lowercase, actual>) cached in memory
//!  - resolution cache (style, species, form, shiny, gender) -> Option<url>
//! so resolving a team only touches the directories actually needed, once.

use crate::gen::form_suffix_map::form_suffix;
use crate::logger::Logger;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use unicode_normalization::UnicodeNormalization;

pub const SPRITE_EXTS: [&str; 5] = [".png", ".gif", ".jpg", ".jpeg", ".webp"];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Style {
    pub id: String,
    pub name: String,
    pub region: String,
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub extensions: Vec<String>,
    #[serde(rename = "namingPattern")]
    pub naming_pattern: String,
    pub generations: Vec<u32>,
    #[serde(rename = "fileCount")]
    pub file_count: usize,
    #[serde(rename = "genderDirs", skip_serializing_if = "Option::is_none")]
    pub gender_dirs: Option<HashMap<String, String>>,
}

#[derive(Clone, Debug, Default)]
pub struct ResolveOptions {
    pub form: Option<String>,
    pub shiny: bool,
    pub gender: Option<String>,
    pub style_id: Option<String>,
}

impl ResolveOptions {
    /// Convert the `form` JSON value the way JS truthiness would:
    /// 0 / "" / null -> None, otherwise the string representation.
    pub fn form_from_value(v: Option<&serde_json::Value>) -> Option<String> {
        match v {
            Some(serde_json::Value::String(s)) if !s.is_empty() => Some(s.clone()),
            Some(serde_json::Value::Number(n)) => {
                let f = n.as_f64().unwrap_or(0.0);
                if f == 0.0 {
                    None
                } else {
                    Some(n.to_string())
                }
            }
            _ => None,
        }
    }
}

pub struct SpritesEngine {
    pub root: PathBuf,
    styles: Mutex<Option<Vec<Style>>>,
    dir_cache: Mutex<HashMap<PathBuf, HashMap<String, String>>>,
    dir_entries_cache: Mutex<HashMap<PathBuf, Vec<(String, bool)>>>,
    resolve_cache: Mutex<HashMap<String, Option<String>>>,
    logger: Arc<Logger>,
}

fn ext_lower(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default()
}

fn is_sprite_ext(ext: &str) -> bool {
    SPRITE_EXTS.contains(&ext)
}

impl SpritesEngine {
    pub fn new(root: PathBuf, logger: Arc<Logger>) -> Self {
        SpritesEngine {
            root,
            styles: Mutex::new(None),
            dir_cache: Mutex::new(HashMap::new()),
            dir_entries_cache: Mutex::new(HashMap::new()),
            resolve_cache: Mutex::new(HashMap::new()),
            logger,
        }
    }

    pub fn invalidate(&self) {
        *self.styles.lock().unwrap() = None;
        self.dir_cache.lock().unwrap().clear();
        self.dir_entries_cache.lock().unwrap().clear();
        self.resolve_cache.lock().unwrap().clear();
    }

    /// Cached directory listing (lowercase -> actual file name).
    fn dir_map(&self, dir: &Path) -> Option<HashMap<String, String>> {
        {
            let cache = self.dir_cache.lock().unwrap();
            if let Some(m) = cache.get(dir) {
                return Some(m.clone());
            }
        }
        let entries = fs::read_dir(dir).ok()?;
        let mut map = HashMap::new();
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            map.insert(name.to_lowercase(), name);
        }
        self.dir_cache.lock().unwrap().insert(dir.to_path_buf(), map.clone());
        Some(map)
    }

    /// Cached directory entries (name, is_dir) preserving raw names.
    fn dir_entries(&self, dir: &Path) -> Vec<(String, bool)> {
        {
            let cache = self.dir_entries_cache.lock().unwrap();
            if let Some(v) = cache.get(dir) {
                return v.clone();
            }
        }
        let mut out = Vec::new();
        if let Ok(entries) = fs::read_dir(dir) {
            for e in entries.flatten() {
                let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                out.push((e.file_name().to_string_lossy().to_string(), is_dir));
            }
        }
        self.dir_entries_cache.lock().unwrap().insert(dir.to_path_buf(), out.clone());
        out
    }

    // ==================== Style scanning ====================

    pub fn list_styles(&self) -> Vec<Style> {
        {
            let guard = self.styles.lock().unwrap();
            if let Some(list) = guard.as_ref() {
                return list.clone();
            }
        }
        let scanned = self.scan_sprites_uncached();
        *self.styles.lock().unwrap() = Some(scanned.clone());
        scanned
    }

    fn scan_sprites_uncached(&self) -> Vec<Style> {
        if !self.root.exists() {
            self.logger.warn("Sprites", &format!("Sprites directory not found: {}", self.root.display()));
            return Vec::new();
        }
        let mut results: Vec<Style> = Vec::new();
        let region_dirs: Vec<String> = self
            .dir_entries(&self.root)
            .into_iter()
            .filter(|(_, is_dir)| *is_dir)
            .map(|(name, _)| name)
            .collect();
        for region in region_dirs {
            let region_path = self.root.join(&region);
            self.scan_dir(&region_path, &region, &region, &mut results);
        }

        // Deduplicate styles by name: merge file lists from duplicates
        let mut by_name: Vec<Style> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        for s in results.iter() {
            if let Some(&idx) = index.get(&s.name) {
                let existing = &mut by_name[idx];
                existing.file_count += s.file_count;
                if let Some(sg) = &s.gender_dirs {
                    let entry = existing.gender_dirs.get_or_insert_with(HashMap::new);
                    for (k, v) in sg {
                        entry.insert(k.clone(), v.clone());
                    }
                }
                let mut exts: HashSet<String> = existing.extensions.iter().cloned().collect();
                for e in &s.extensions {
                    exts.insert(e.clone());
                }
                existing.extensions = exts.into_iter().collect();
            } else {
                index.insert(s.name.clone(), by_name.len());
                by_name.push(s.clone());
            }
        }
        self.logger.info(
            "Sprites",
            &format!("Scanned {} styles from {} ({} before dedup)", by_name.len(), self.root.display(), results.len()),
        );
        by_name
    }

    fn scan_dir(&self, dir_path: &Path, region_name: &str, display_name: &str, results: &mut Vec<Style>) {
        let entries = match fs::read_dir(dir_path) {
            Ok(e) => e,
            Err(_) => return,
        };
        let mut direct_files: Vec<String> = Vec::new();
        let mut subdirs: Vec<String> = Vec::new();
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                subdirs.push(name);
            } else {
                direct_files.push(name);
            }
        }
        let sprite_files: Vec<String> = direct_files
            .iter()
            .filter(|f| is_sprite_ext(&ext_lower(f)))
            .cloned()
            .collect();

        let mut gender_groups: HashMap<String, HashMap<String, PathBuf>> = HashMap::new();
        let mut variant_dirs: Vec<String> = Vec::new();
        let mut style_dirs: Vec<String> = Vec::new();

        let is_variant_dir = |name: &str| -> bool {
            const VARIANT_NAMES: [&str; 9] = [
                "shiny", "animated", "forms", "alternate versions",
                "icon", "icons", "portraits", "trainers", "eggs",
            ];
            let lower = name.to_lowercase();
            VARIANT_NAMES.iter().any(|v| lower == *v || lower.starts_with(&format!("{} ", v)))
        };

        for sub in &subdirs {
            let lower = sub.to_lowercase();
            if lower.contains("shiny") {
                variant_dirs.push(sub.clone());
                continue;
            }
            if is_gender_dir(sub) {
                let key = if lower == "male" || lower == "macho" { "male" } else { "female" };
                gender_groups
                    .entry("_exact".to_string())
                    .or_default()
                    .insert(key.to_string(), dir_path.join(sub));
                continue;
            }
            if let Some((gender, base)) = parse_gender_dir_name(sub) {
                gender_groups.entry(base).or_default().insert(gender, dir_path.join(sub));
                continue;
            }
            if is_variant_dir(sub) {
                variant_dirs.push(sub.clone());
                continue;
            }
            style_dirs.push(sub.clone());
        }

        // Count all files: direct + variant subdirs (skip shiny)
        let mut all_sprite_files: Vec<String> = sprite_files.clone();
        let mut variant_source_path: Option<String> = None;
        for vdir in &variant_dirs {
            if vdir.to_lowercase().contains("shiny") {
                continue;
            }
            let vpath = dir_path.join(vdir);
            if let Ok(rd) = fs::read_dir(&vpath) {
                for e in rd.flatten() {
                    if e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                        let n = e.file_name().to_string_lossy().to_string();
                        if is_sprite_ext(&ext_lower(&n)) {
                            all_sprite_files.push(n);
                        }
                    }
                }
            }
        }

        let has_gender_groups = !gender_groups.is_empty();

        // If parent has no direct files but has gender groups, create gender-merged styles
        if sprite_files.is_empty() && has_gender_groups {
            let group_keys: Vec<String> = gender_groups.keys().cloned().collect();
            for (base_key, gender_paths) in gender_groups.iter() {
                let male_count = gender_paths
                    .get("male")
                    .map(|p| count_sprite_files(p))
                    .unwrap_or(0);
                let female_count = gender_paths
                    .get("female")
                    .map(|p| count_sprite_files(p))
                    .unwrap_or(0);
                let total_count = male_count + female_count + all_sprite_files.len();
                if total_count == 0 {
                    continue;
                }
                let group_display_name = if base_key == "_exact" && group_keys.len() == 1 {
                    display_name.to_string()
                } else {
                    format!("{} - {}", display_name, base_key)
                };
                let id = build_style_id(region_name, &group_display_name);

                let mut all_exts: Vec<String> = Vec::new();
                let mut all_naming: Vec<String> = Vec::new();
                for f in &all_sprite_files {
                    let e = ext_lower(f);
                    if !all_exts.contains(&e) {
                        all_exts.push(e);
                    }
                    all_naming.push(f.clone());
                }
                for gdir in gender_paths.values() {
                    if !gdir.exists() {
                        continue;
                    }
                    if let Ok(rd) = fs::read_dir(gdir) {
                        for e in rd.flatten() {
                            let n = e.file_name().to_string_lossy().to_string();
                            let ext = ext_lower(&n);
                            if is_sprite_ext(&ext) {
                                if !all_exts.contains(&ext) {
                                    all_exts.push(ext);
                                }
                                all_naming.push(n);
                            }
                        }
                    }
                }

                let mut style_path = rel_slash(&self.root, dir_path);
                for gdir in gender_paths.values() {
                    if gdir.exists() && count_sprite_files(gdir) > 0 {
                        style_path = rel_slash(&self.root, gdir);
                        break;
                    }
                }
                let mut gdrp: HashMap<String, String> = HashMap::new();
                for (key, gdir) in gender_paths.iter() {
                    if gdir.exists() {
                        gdrp.insert(key.clone(), rel_slash(&self.root, gdir));
                    }
                }
                let ext_list: Vec<String> = all_exts.iter().cloned().collect();
                let type_files: Vec<String> = ext_list.iter().map(|e| format!("file{}", e)).collect();
                results.push(Style {
                    id,
                    name: group_display_name,
                    region: region_name.to_string(),
                    path: style_path,
                    kind: detect_type(&type_files).to_string(),
                    extensions: ext_list,
                    naming_pattern: detect_naming_pattern(&all_naming).to_string(),
                    generations: detect_generations(region_name),
                    file_count: total_count,
                    gender_dirs: Some(gdrp),
                });
            }
        }

        // Process style subdirectories
        for sub in &style_dirs {
            let sub_path = dir_path.join(sub);
            let sub_entries: Vec<(String, bool)> = fs::read_dir(&sub_path)
                .map(|rd| {
                    rd.flatten()
                        .map(|e| (e.file_name().to_string_lossy().to_string(), e.file_type().map(|t| t.is_dir()).unwrap_or(false)))
                        .collect()
                })
                .unwrap_or_default();
            let has_grandchildren = sub_entries.iter().any(|(_, is_dir)| *is_dir);
            let sub_files: Vec<String> = sub_entries
                .iter()
                .filter(|(_, is_dir)| !*is_dir)
                .map(|(n, _)| n.clone())
                .filter(|f| is_sprite_ext(&ext_lower(f)))
                .collect();

            if sub_files.len() < 51 && !has_grandchildren {
                all_sprite_files.extend(sub_files);
                if variant_source_path.is_none() {
                    variant_source_path = Some(rel_slash(&self.root, &sub_path));
                }
                continue;
            }

            if is_form_dir(sub) && !has_grandchildren {
                all_sprite_files.extend(sub_files);
                if variant_source_path.is_none() {
                    variant_source_path = Some(rel_slash(&self.root, &sub_path));
                }
                continue;
            }

            if !sub_files.is_empty() || has_grandchildren {
                let child_display_name = format!("{} - {}", display_name, sub);
                let sub_dirs: Vec<String> = sub_entries
                    .iter()
                    .filter(|(_, is_dir)| *is_dir)
                    .map(|(n, _)| n.clone())
                    .collect();
                let gender_sub_count = sub_dirs
                    .iter()
                    .filter(|n| {
                        let lower = n.to_lowercase();
                        lower == "female" || lower == "male" || lower == "macho" || lower == "hembra" || parse_gender_dir_name(n).is_some()
                    })
                    .count();
                let skip_recurse = !sub_dirs.is_empty() && gender_sub_count == sub_dirs.len();
                if skip_recurse {
                    all_sprite_files.extend(sub_files);
                    if variant_source_path.is_none() {
                        variant_source_path = Some(rel_slash(&self.root, &sub_path));
                    }
                    continue;
                }
                self.scan_dir(&sub_path, region_name, &child_display_name, results);
            }
        }

        // Create style from direct + variant files
        if !all_sprite_files.is_empty() {
            let relative_path = if !sprite_files.is_empty() {
                rel_slash(&self.root, dir_path)
            } else {
                variant_source_path.unwrap_or_else(|| rel_slash(&self.root, dir_path))
            };
            let id = build_style_id(region_name, display_name);
            let mut exts: Vec<String> = Vec::new();
            for f in &all_sprite_files {
                let e = ext_lower(f);
                if !exts.contains(&e) {
                    exts.push(e);
                }
            }
            let mut style_obj = Style {
                id,
                name: display_name.to_string(),
                region: region_name.to_string(),
                path: relative_path,
                kind: detect_type(&all_sprite_files).to_string(),
                extensions: exts,
                naming_pattern: detect_naming_pattern(&all_sprite_files).to_string(),
                generations: detect_generations(region_name),
                file_count: all_sprite_files.len(),
                gender_dirs: None,
            };
            if has_gender_groups {
                if let Some(exact) = gender_groups.get("_exact") {
                    let mut gdrp: HashMap<String, String> = HashMap::new();
                    for (key, gdir) in exact.iter() {
                        if gdir.exists() {
                            gdrp.insert(key.clone(), rel_slash(&self.root, gdir));
                        }
                    }
                    if !gdrp.is_empty() {
                        style_obj.gender_dirs = Some(gdrp);
                    }
                }
            }
            results.push(style_obj);
        }
    }

    // ==================== Resolution ====================

    pub fn resolve(&self, style_path: Option<&str>, species_id: i64, options: &ResolveOptions) -> Option<String> {
        let key = format!(
            "{:?}|{:?}|{}|{:?}|{}|{:?}",
            options.style_id, style_path, species_id, options.form, options.shiny, options.gender
        );
        {
            let cache = self.resolve_cache.lock().unwrap();
            if let Some(hit) = cache.get(&key) {
                return hit.clone();
            }
        }
        let result = self.resolve_uncached(style_path, species_id, options);
        self.resolve_cache.lock().unwrap().insert(key, result.clone());
        result
    }

    fn resolve_uncached(&self, style_path: Option<&str>, species_id: i64, options: &ResolveOptions) -> Option<String> {
        let style_id = options.style_id.clone();
        let form = options.form.clone();
        let shiny = options.shiny;
        let gender = options.gender.clone();
        let root = self.root.clone();

        let mut dir: Option<PathBuf> = None;
        let mut relative_base: String = String::new();
        let mut gender_dirs: Option<HashMap<String, String>> = None;
        if let Some(ref sid) = style_id {
            let styles = self.list_styles();
            let mut matched_style: Option<Style> = styles.iter().find(|s| &s.id == sid).cloned();
            if matched_style.is_none() {
                if let Some(sp) = style_path {
                    let last_segment = sp.split('/').last().unwrap_or("").split('\\').last().unwrap_or("");
                    matched_style = styles
                        .iter()
                        .find(|s| s.name == last_segment || s.name.starts_with(&format!("{} -", last_segment)))
                        .cloned();
                }
            }
            if let Some(ms) = &matched_style {
                dir = Some(root.join(&ms.path));
                relative_base = ms.path.clone();
                gender_dirs = ms.gender_dirs.clone();
            }
        }

        let dir = match dir {
            Some(d) => d,
            None => match style_path {
                Some(sp) if !sp.is_empty() => {
                    let d = if Path::new(sp).is_absolute() {
                        PathBuf::from(sp)
                    } else {
                        root.join(sp)
                    };
                    relative_base = rel_slash(&root, &d);
                    d
                }
                _ => {
                    self.logger.warn("Sprites", &format!("No stylePath or match found for styleId={:?}", style_id));
                    return None;
                }
            },
        };

        if !dir.exists() {
            self.logger.warn("Sprites", &format!("Style dir NOT found: {}", dir.display()));
            return None;
        }

        let id_str = species_id.to_string();
        let id_padded3 = format!("{:0>3}", id_str);
        let id_padded4 = format!("{:0>4}", id_str);
        let id_bt = format!("BT{}", id_padded3);
        let bare_ids: HashSet<String> = [id_str.clone(), id_padded3.clone(), id_padded4.clone()].into_iter().collect();
        let has_modifiers = form.is_some() || shiny || gender.is_some();

        // ---- gender dirs branch ----
        if let Some(gd) = &gender_dirs {
            if gd.contains_key("male") || gd.contains_key("female") {
                let gender_lower = gender.as_ref().map(|g| g.to_lowercase());
                let mut search_dirs: Vec<(String, PathBuf, String)> = Vec::new();
                let push_dir = |vec: &mut Vec<(String, PathBuf, String)>, key: &str, rel: &String| {
                    vec.push((key.to_string(), root.join(rel), rel.clone()));
                };
                match gender_lower.as_deref() {
                    Some("male") | Some("m") | Some("macho") => {
                        if let Some(rel) = gd.get("male") {
                            push_dir(&mut search_dirs, "male", rel);
                        }
                        if let Some(rel) = gd.get("female") {
                            push_dir(&mut search_dirs, "female", rel);
                        }
                    }
                    Some("female") | Some("f") | Some("hembra") => {
                        if let Some(rel) = gd.get("female") {
                            push_dir(&mut search_dirs, "female", rel);
                        }
                        if let Some(rel) = gd.get("male") {
                            push_dir(&mut search_dirs, "male", rel);
                        }
                    }
                    _ => {
                        if let Some(rel) = gd.get("male") {
                            push_dir(&mut search_dirs, "male", rel);
                        }
                        if let Some(rel) = gd.get("female") {
                            push_dir(&mut search_dirs, "female", rel);
                        }
                    }
                }
                if !gd.contains_key("male") {
                    if let Some(frel) = gd.get("female") {
                        let parent_dir = root.join(frel).parent().map(|p| p.to_path_buf());
                        if let Some(p) = parent_dir {
                            if p != root.join(frel) && p.exists() {
                                let prel = rel_slash(&root, &p);
                                search_dirs.push(("default".to_string(), p, prel));
                            }
                        }
                    }
                }

                for (_, g_abs, g_rel) in search_dirs {
                    if !g_abs.exists() {
                        continue;
                    }
                    if shiny {
                        if let Some(r) = self.find_in_shiny_dirs_for_gender(&g_abs, &g_rel, &id_str, &id_padded3, &id_padded4, &form, &gender, &root) {
                            return Some(r);
                        }
                    }
                    let candidates = all_basenames(&id_str, &id_padded3, &id_padded4, &id_bt, form.as_deref(), shiny, gender.as_deref());
                    for c in &candidates {
                        if has_modifiers && bare_ids.contains(c) {
                            continue;
                        }
                        if let Some(found) = self.file_exists_in_dir(&g_abs, &g_rel, c) {
                            return Some(found);
                        }
                    }
                    if let Some(r) = self.fuzzy_find(&g_abs, &g_rel, &id_str, form.as_deref(), shiny, gender.as_deref()) {
                        return Some(r);
                    }
                    for (sub_name, is_dir) in self.dir_entries(&g_abs) {
                        if !is_dir || sub_name.to_lowercase().contains("shiny") {
                            continue;
                        }
                        let sub_abs = g_abs.join(&sub_name);
                        let sub_rel = format!("{}/{}", g_rel, sub_name);
                        let sub_candidates = all_basenames(&id_str, &id_padded3, &id_padded4, &id_bt, form.as_deref(), shiny, gender.as_deref());
                        for c in &sub_candidates {
                            if has_modifiers && bare_ids.contains(c) {
                                continue;
                            }
                            if let Some(found) = self.file_exists_in_dir(&sub_abs, &sub_rel, c) {
                                return Some(found);
                            }
                        }
                        if let Some(r) = self.fuzzy_find(&sub_abs, &sub_rel, &id_str, form.as_deref(), shiny, gender.as_deref()) {
                            return Some(r);
                        }
                    }
                }
                self.logger.warn("Sprites", &format!("No sprite found for species {} in gender dirs of {}", species_id, relative_base));
                return None;
            }
        }

        // 1. Shiny subdirs first when shiny requested
        if shiny {
            if let Some(r) = self.find_in_shiny_dirs(&dir, &relative_base, &id_str, &id_padded3, &id_padded4, form.as_deref(), &gender, &root) {
                return Some(r);
            }
        }

        // 2. Exact candidates in main dir
        let candidates = all_basenames(&id_str, &id_padded3, &id_padded4, &id_bt, form.as_deref(), shiny, gender.as_deref());
        for c in &candidates {
            if has_modifiers && bare_ids.contains(c) {
                continue;
            }
            if let Some(found) = self.file_exists(&dir, &relative_base, None, c) {
                return Some(found);
            }
        }

        // 3. Fuzzy in main dir
        if let Some(r) = self.fuzzy_find(&dir, &relative_base, &id_str, form.as_deref(), shiny, gender.as_deref()) {
            return Some(r);
        }

        // 4. Named subdirectories
        for (sub_name, is_dir) in self.dir_entries(&dir) {
            if !is_dir || sub_name.to_lowercase().contains("shiny") {
                continue;
            }
            let sub_candidates = all_basenames(&id_str, &id_padded3, &id_padded4, &id_bt, form.as_deref(), shiny, gender.as_deref());
            for c in &sub_candidates {
                if has_modifiers && bare_ids.contains(c) {
                    continue;
                }
                if let Some(found) = self.file_exists(&dir, &relative_base, Some(&sub_name), c) {
                    return Some(found);
                }
            }
            if let Some(r) = self.fuzzy_find(&dir.join(&sub_name), &format!("{}/{}", relative_base, sub_name), &id_str, form.as_deref(), shiny, gender.as_deref()) {
                return Some(r);
            }
        }

        // 5. Last resort: base form
        if has_modifiers {
            let base_candidates = all_basenames(&id_str, &id_padded3, &id_padded4, &id_bt, None, false, None);
            for c in &base_candidates {
                if let Some(found) = self.file_exists(&dir, &relative_base, None, c) {
                    return Some(found);
                }
            }
            if let Some(r) = self.fuzzy_find(&dir, &relative_base, &id_str, None, false, None) {
                return Some(r);
            }
        }

        self.logger.warn("Sprites", &format!("No sprite found for species {} in {}", species_id, dir.display()));
        None
    }

    fn file_exists(&self, dir: &Path, relative_base: &str, subdir: Option<&str>, basename: &str) -> Option<String> {
        let search_dir = match subdir {
            Some(sd) => dir.join(sd),
            None => dir.to_path_buf(),
        };
        if !search_dir.exists() {
            return None;
        }
        let files_lower = self.dir_map(&search_dir)?;
        for ext in SPRITE_EXTS {
            let key = format!("{}{}", basename.to_lowercase(), ext);
            if let Some(actual) = files_lower.get(&key) {
                let url_path = match subdir {
                    Some(sd) => format!("{}/{}/{}", relative_base, sd, actual),
                    None => format!("{}/{}", relative_base, actual),
                };
                return Some(format!("/sprites/{}", url_path.replace('\\', "/")));
            }
        }
        None
    }

    fn file_exists_in_dir(&self, abs_dir: &Path, rel_base: &str, basename: &str) -> Option<String> {
        if !abs_dir.exists() {
            return None;
        }
        let files_lower = self.dir_map(abs_dir)?;
        for ext in SPRITE_EXTS {
            let key = format!("{}{}", basename.to_lowercase(), ext);
            if let Some(actual) = files_lower.get(&key) {
                return Some(format!("/sprites/{}", format!("{}/{}", rel_base, actual).replace('\\', "/")));
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn find_in_shiny_dirs(
        &self,
        dir: &Path,
        relative_base: &str,
        id_str: &str,
        p3: &str,
        p4: &str,
        form: Option<&str>,
        gender: &Option<String>,
        root: &Path,
    ) -> Option<String> {
        let _ = relative_base;
        let style_base_name = dir.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let mut dirs_to_check: Vec<PathBuf> = vec![dir.to_path_buf()];
        if let Some(parent) = dir.parent() {
            if parent != dir && parent.exists() {
                dirs_to_check.push(parent.to_path_buf());
            }
        }
        let id_bt = format!("BT{}", p3);
        for check_dir in dirs_to_check {
            if !check_dir.exists() {
                continue;
            }
            let entries = self.dir_entries(&check_dir);
            let shiny_dirs: Vec<String> = entries
                .into_iter()
                .filter(|(n, is_dir)| *is_dir && n.to_lowercase().contains("shiny"))
                .map(|(n, _)| n)
                .collect();
            let matching: Vec<String> = shiny_dirs
                .iter()
                .filter(|e| {
                    let n = e.to_lowercase();
                    n.contains(&style_base_name) || style_base_name.contains(n.replace("shiny", "").trim())
                })
                .cloned()
                .collect();
            let mut to_check = matching.clone();
            for s in &shiny_dirs {
                if !matching.contains(s) {
                    to_check.push(s.clone());
                }
            }
            for entry_name in to_check {
                let shiny_dir = check_dir.join(&entry_name);
                let shiny_rel_base = rel_slash(root, &shiny_dir);
                let candidates = all_basenames(id_str, p3, p4, &id_bt, form, false, gender.as_deref());
                for c in &candidates {
                    if let Some(found) = self.file_exists_in_dir(&shiny_dir, &shiny_rel_base, c) {
                        return Some(found);
                    }
                }
                if let Some(fuzzy) = self.fuzzy_find(&shiny_dir, &shiny_rel_base, id_str, form, false, gender.as_deref()) {
                    return Some(fuzzy);
                }
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn find_in_shiny_dirs_for_gender(
        &self,
        g_dir_abs: &Path,
        g_dir_rel: &str,
        id_str: &str,
        p3: &str,
        p4: &str,
        form: &Option<String>,
        gender: &Option<String>,
        _root: &Path,
    ) -> Option<String> {
        let mut dirs_to_check: Vec<(PathBuf, String)> = Vec::new();
        if g_dir_abs.exists() {
            for (name, is_dir) in self.dir_entries(g_dir_abs) {
                if is_dir && name.to_lowercase().contains("shiny") {
                    dirs_to_check.push((g_dir_abs.join(&name), format!("{}/{}", g_dir_rel, name)));
                }
            }
        }
        if let Some(parent_dir) = g_dir_abs.parent() {
            let parent_rel_base = dirname_js(g_dir_rel);
            if parent_dir.exists() {
                let gender_name = g_dir_abs
                    .file_name()
                    .map(|n| n.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                for (sib_name, is_dir) in self.dir_entries(parent_dir) {
                    if !is_dir {
                        continue;
                    }
                    let sib_lower = sib_name.to_lowercase();
                    if sib_lower.contains("shiny") {
                        let gender_word_re = Regex::new(&format!(
                            "(?i)(?:^|[-_.\\s]){}(?:[-_.\\s]|$)",
                            regex::escape(&gender_name)
                        ));
                        let matches_regex = gender_word_re.map(|re| re.is_match(&sib_lower)).unwrap_or(false);
                        let sib_without_shiny = sib_lower.replace("shiny", "").trim().to_string();
                        let matches_gender = matches_regex || gender_name == sib_without_shiny;
                        if matches_gender {
                            let abs_path = parent_dir.join(&sib_name);
                            if !dirs_to_check.iter().any(|(p, _)| *p == abs_path) {
                                dirs_to_check.push((abs_path, format!("{}/{}", parent_rel_base, sib_name)));
                            }
                        }
                    }
                }
            }
        }

        let id_bt = format!("BT{}", p3);
        let bare_ids: HashSet<String> = [id_str.to_string(), p3.to_string(), p4.to_string()].into_iter().collect();
        for (shiny_abs, shiny_rel) in dirs_to_check {
            if !shiny_abs.exists() {
                continue;
            }
            let candidates = all_basenames(id_str, p3, p4, &id_bt, form.as_deref(), false, gender.as_deref());
            for c in &candidates {
                if form.is_some() && bare_ids.contains(c) {
                    continue;
                }
                if let Some(found) = self.file_exists_in_dir(&shiny_abs, &shiny_rel, c) {
                    return Some(found);
                }
            }
            if let Some(fuzzy) = self.fuzzy_find(&shiny_abs, &shiny_rel, id_str, form.as_deref(), false, gender.as_deref()) {
                return Some(fuzzy);
            }
            for c in &candidates {
                if !bare_ids.contains(c) {
                    continue;
                }
                if let Some(found) = self.file_exists_in_dir(&shiny_abs, &shiny_rel, c) {
                    return Some(found);
                }
            }
        }
        None
    }

    fn fuzzy_find(
        &self,
        search_dir: &Path,
        rel_base: &str,
        num_str: &str,
        form: Option<&str>,
        shiny_flag: bool,
        gender_val: Option<&str>,
    ) -> Option<String> {
        if !search_dir.exists() {
            return None;
        }
        let files: Vec<String> = self
            .dir_entries(search_dir)
            .into_iter()
            .filter(|(_, is_dir)| !*is_dir)
            .map(|(name, _)| name)
            .collect();

        let form_info: Option<(String, Option<String>, Option<String>)> = form.map(|f| {
            let (named, code, number) = form_suffix(f);
            (named, code.map(|s| s.to_string()), number.map(|s| s.to_string()))
        });
        let gender_code: Option<String> = gender_val.map(|g| match g.to_lowercase().as_str() {
            "female" => "f".to_string(),
            "male" => "m".to_string(),
            "f" => "f".to_string(),
            "m" => "m".to_string(),
            other => other.to_string(),
        });
        let id_padded3 = format!("{:0>3}", num_str);

        let mut best_match: Option<String> = None;
        let mut best_score: i32 = i32::MIN;

        for file in files {
            let ext = ext_lower(&file);
            if !SPRITE_EXTS.contains(&ext.as_str()) {
                continue;
            }
            let base = strip_ext_exact(&file, &ext);
            let base_lower = base.to_lowercase();
            let base_upper = base.to_uppercase();
            let mut score: i32 = 0;

            // Exact ID match (various paddings)
            if base == num_str || base == id_padded3 || base == format!("{:0>4}", num_str) {
                score = 1000;
                if form_info.is_some() {
                    score -= 200;
                }
            // BT prefix match
            } else if base_upper.starts_with(&format!("BT{}", id_padded3)) {
                score = 900;
            // pm prefix (BDSP style: pm0004_00_00_00_L.png)
            } else if RE_PM_PREFIX.is_match(&base) {
                if let Some(cap) = RE_PM_NUM.captures(&base) {
                    if &cap[1] == num_str {
                        score = 800;
                        if let Some((_, Some(code), _)) = &form_info {
                            if base.contains(&format!("_{}", code)) {
                                score += 50;
                            }
                        }
                    }
                }
            // Prefix with double-underscore ID (conquest-portrait__004.png)
            } else if RE_DUNDERSCORE.is_match(&base_lower) {
                if let Some(cap) = RE_DUNDERSCORE_NUM.captures(&base) {
                    if cap[1].trim_start_matches('0') == num_str {
                        score = 800;
                    }
                }
            }

            // Starts with padded ID followed by separator
            if score == 0 && RE_ID_SEP.is_match(&base) {
                if let Some(cap) = RE_LEADING_DIGITS.captures(&base) {
                    if &cap[1] == num_str {
                        score = 800;
                        if let Some((named, _, _)) = &form_info {
                            let named_lower = named.to_lowercase();
                            let alt_names: Vec<String> = match named_lower.as_str() {
                                "gmax" => vec!["gigantamax".to_string()],
                                "gigantamax" => vec!["gmax".to_string()],
                                "mega-x" => vec!["mega x".to_string(), "mega-x".to_string()],
                                "mega-y" => vec!["mega y".to_string(), "mega-y".to_string()],
                                _ => vec![],
                            };
                            let mut names_to_check = vec![named_lower.clone()];
                            names_to_check.extend(alt_names);
                            let matches_form = names_to_check.iter().any(|name| {
                                if &base_lower == name {
                                    return true;
                                }
                                word_boundary_match(&base_lower, name)
                            });
                            if matches_form {
                                score += 50;
                            }
                        } else if form_info.is_none() {
                            const FORM_KEYWORDS: &[&str] = &[
                                "alola", "galar", "hisui", "paldea", "mega", "gmax", "gigantamax",
                                "attack", "defense", "speed", "zen", "blade", "shield", "east", "west",
                                "sunshine", "overcast", "rainy", "snowy", "sunny", "school", "solo",
                                "aria", "pirouette", "incarnate", "therian", "resolute", "ordinary",
                                "black", "white", "dusk", "midday", "midnight", "ultra", "origin",
                                "altered", "neutral", "hero", "land", "sky", "noice", "antique", "phony",
                                "average", "large", "small", "super", "nosparks", "cap", "belle",
                            ];
                            let has_form_keyword = FORM_KEYWORDS.iter().any(|kw| {
                                if word_boundary_match(&base_lower, kw) {
                                    return true;
                                }
                                base_lower
                                    .split(|c| c == '-' || c == '_' || c == '.' || c == ' ')
                                    .any(|seg| seg.starts_with(kw) && seg != *kw && seg.len() > kw.len())
                            });
                            if has_form_keyword {
                                score -= 200;
                            }
                            if gender_code.is_none()
                                && (base_lower.ends_with("-f") || base_lower.ends_with("-m") || base_lower.ends_with("_f") || base_lower.ends_with("_m"))
                            {
                                score -= 100;
                            }
                            let file_segments: Vec<&str> = base.split(|c| c == '-' || c == '_' || c == '.').collect();
                            if file_segments.len() <= 2 {
                                score += 5;
                            }
                            let word_count = base.split_whitespace().count();
                            if word_count <= 2 {
                                score += 5;
                            }
                        }
                        if let Some((_, Some(code), _)) = &form_info {
                            if base_lower.contains(&code.to_lowercase()) {
                                score += 50;
                            }
                        }
                        if let Some(gc) = &gender_code {
                            let patterns = [format!("-{}", gc), "-female".to_string(), format!("_{}", gc), "_female".to_string()];
                            if patterns.iter().any(|p| base_lower.ends_with(p)) || patterns.iter().any(|p| base_lower.contains(&format!("{}-s", p))) {
                                score += 40;
                            }
                        }
                        if !shiny_flag && (base_lower.ends_with("-s") || base_lower.ends_with("-shiny") || base_lower.ends_with("_s")) {
                            let ends_with_underscore_s = base_lower.ends_with("_s");
                            let ends_with_hyphen_s = base_lower.ends_with("-s") && !base_lower.ends_with("-shiny");
                            let form_code_is_s = form_info
                                .as_ref()
                                .and_then(|(_, code, _)| code.as_ref())
                                .map(|c| c.to_lowercase() == "s")
                                .unwrap_or(false);
                            let is_hyphen_form_match = ends_with_hyphen_s && form_code_is_s;
                            if !is_hyphen_form_match {
                                let _ = ends_with_underscore_s;
                                score -= 200;
                            }
                        }
                        if shiny_flag
                            && (base_lower.ends_with("-s") || base_lower.ends_with("-shiny") || base_lower.ends_with("_s") || base_lower.ends_with('s'))
                        {
                            score += 20;
                        }
                    }
                }
            }

            // Starts with numeric ID directly (no separator, like RSE: 351fire.png)
            if score == 0 && RE_DIGITS_THEN_LETTER.is_match(&base_lower) {
                if let Some(cap) = RE_LEADING_DIGITS.captures(&base_lower) {
                    if cap[1].trim_start_matches('0') == num_str {
                        score = 700;
                        if let Some((named, _, _)) = &form_info {
                            let named_lower = named.to_lowercase();
                            if base_lower.ends_with(&named_lower) || base_lower.contains(&format!("{}back", named_lower)) {
                                score += 50;
                            }
                        }
                        if !shiny_flag && base_lower.ends_with('s') && !RE_FORM_PROTECT.is_match(&base_lower) {
                            score -= 200;
                        }
                        if shiny_flag && base_lower.ends_with('s') {
                            score += 20;
                        }
                    }
                }
            }

            // pokeicon_l_NNNN_* format (LEGENDS ARCEUS)
            if score == 0 && RE_POKEICON.is_match(&base_lower) {
                if let Some(cap) = RE_POKEICON_NUM.captures(&base_lower) {
                    if &cap[1] == num_str {
                        score = 700;
                        if shiny_flag && RE_R_PNG.is_match(&base_lower) {
                            score += 30;
                        }
                        if !shiny_flag && RE_R_PNG.is_match(&base_lower) {
                            score -= 200;
                        }
                        if form_info.is_some() {
                            score += 50;
                        }
                    }
                }
            }

            // Sugimori style: "0025 Pikachu Alola" (space-separated)
            if score == 0 && RE_SUGIMORI.is_match(&base) {
                if let Some(cap) = RE_LEADING_DIGITS.captures(&base) {
                    if &cap[1] == num_str {
                        score = 600;
                        if let Some((named, _, _)) = &form_info {
                            let named_lower = named.to_lowercase();
                            let words: Vec<&str> = base_lower.split_whitespace().collect();
                            if words.iter().any(|w| *w == named_lower) {
                                score += 80;
                            }
                        } else if form_info.is_none() {
                            let words: Vec<&str> = base.trim().split_whitespace().collect();
                            if words.len() == 2 {
                                score += 10;
                            }
                            const FORM_KEYWORDS: &[&str] = &[
                                "alola", "galar", "hisui", "paldea", "mega", "gmax", "gigantamax",
                                "belle", "cap", "attack", "defense", "speed", "zen",
                            ];
                            let has_form_keyword = words.iter().skip(2).any(|w| {
                                let wl = w.to_lowercase();
                                FORM_KEYWORDS.iter().any(|kw| wl.contains(kw))
                            });
                            if has_form_keyword {
                                score -= 200;
                            }
                        }
                        if let Some(gc) = &gender_code {
                            if base_lower.contains(gc) {
                                score += 30;
                            }
                        }
                        if shiny_flag && base_lower.contains("shiny") {
                            score += 20;
                        }
                        if !shiny_flag && base_lower.contains("shiny") {
                            score -= 300;
                        }
                    }
                }
            }

            if score > best_score {
                best_score = score;
                best_match = Some(file);
            }
        }

        if let Some(bm) = best_match {
            if best_score > 0 {
                let url_path = if !rel_base.is_empty() {
                    format!("{}/{}", rel_base, bm)
                } else {
                    bm
                };
                return Some(format!("/sprites/{}", url_path.replace('\\', "/")));
            }
        }
        None
    }

    pub fn get_preview_sprite(&self, style_path: &str) -> Option<String> {
        let dir = self.root.join(style_path);
        if !dir.exists() {
            return None;
        }
        let mut files: Vec<String> = fs::read_dir(&dir)
            .ok()?
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|f| is_sprite_ext(&ext_lower(f)))
            .collect();
        if files.is_empty() {
            return None;
        }
        files.sort_by(|a, b| natural_cmp(a, b));
        Some(format!("{}/{}", style_path, files[0]))
    }
}

// ==================== Free helper functions ====================

fn rel_slash(root: &Path, p: &Path) -> String {
    let rel = p.strip_prefix(root).unwrap_or(p);
    rel.to_string_lossy().replace('\\', "/")
}

fn dirname_js(rel: &str) -> String {
    let norm = rel.replace('\\', "/");
    match norm.rfind('/') {
        Some(0) => "/".to_string(),
        Some(i) => norm[..i].to_string(),
        None => ".".to_string(),
    }
}

fn strip_ext_exact<'a>(file: &'a str, ext_lower: &str) -> &'a str {
    if !ext_lower.is_empty() && file.ends_with(ext_lower) && file.len() > ext_lower.len() {
        &file[..file.len() - ext_lower.len()]
    } else {
        file
    }
}

pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    // Approximation of JS localeCompare(undefined, {numeric: true})
    type Chunk = (String, bool);
    fn chunks(s: &str) -> Vec<Chunk> {
        let mut out: Vec<Chunk> = Vec::new();
        let mut current = String::new();
        let mut current_digits: Option<bool> = None;
        for c in s.chars() {
            let is_digit = c.is_ascii_digit();
            if current_digits.is_some() && current_digits != Some(is_digit) {
                out.push((current.clone(), current_digits == Some(true)));
                current.clear();
            }
            current_digits = Some(is_digit);
            current.push(c);
        }
        if !current.is_empty() {
            out.push((current, current_digits == Some(true)));
        }
        out
    }
    let ca = chunks(a);
    let cb = chunks(b);
    for i in 0..ca.len().max(cb.len()) {
        match (ca.get(i), cb.get(i)) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some((sa, da)), Some((sb, db))) => {
                if *da && *db {
                    let na: u128 = sa.parse().unwrap_or(0);
                    let nb: u128 = sb.parse().unwrap_or(0);
                    if na != nb {
                        return na.cmp(&nb);
                    }
                } else {
                    let la = sa.to_lowercase();
                    let lb = sb.to_lowercase();
                    if la != lb {
                        return la.cmp(&lb);
                    }
                }
            }
        }
    }
    a.cmp(b)
}

static WORD_BOUNDARY_CACHE: Lazy<Mutex<HashMap<String, Regex>>> = Lazy::new(|| Mutex::new(HashMap::new()));

fn word_boundary_match(base_lower: &str, name: &str) -> bool {
    // Cache the compiled regex: compiling one per file/keyword was a big CPU hog.
    let key = name.to_lowercase();
    {
        let cache = WORD_BOUNDARY_CACHE.lock().unwrap();
        if let Some(re) = cache.get(&key) {
            return re.is_match(base_lower);
        }
    }
    let pattern = format!("(?i)(?:^|[-_.\\s]){}(?:[-_.\\s]|$)", regex::escape(&key));
    let re = match Regex::new(&pattern) {
        Ok(r) => r,
        Err(_) => return false,
    };
    let result = re.is_match(base_lower);
    WORD_BOUNDARY_CACHE.lock().unwrap().insert(key, re);
    result
}

static RE_PM_PREFIX: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^pm\d").unwrap());
static RE_PM_NUM: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^pm0*(\d+)").unwrap());
static RE_DUNDERSCORE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^[a-z].+__\d+$").unwrap());
static RE_DUNDERSCORE_NUM: Lazy<Regex> = Lazy::new(|| Regex::new(r"__(0*\d+)$").unwrap());
static RE_ID_SEP: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\d+[-_. ]").unwrap());
static RE_LEADING_DIGITS: Lazy<Regex> = Lazy::new(|| Regex::new(r"^0*(\d+)").unwrap());
static RE_DIGITS_THEN_LETTER: Lazy<Regex> = Lazy::new(|| Regex::new(r"^0*\d+[a-z]").unwrap());
static RE_FORM_PROTECT: Lazy<Regex> = Lazy::new(|| Regex::new(r"attack|defense|speed|shield|incarnate|therian").unwrap());
static RE_POKEICON: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^pokeicon_l_\d+").unwrap());
static RE_POKEICON_NUM: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^pokeicon_l_0*(\d+)").unwrap());
static RE_R_PNG: Lazy<Regex> = Lazy::new(|| Regex::new(r"_r\.png$").unwrap());
static RE_SUGIMORI: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\d+\s+[A-Z]").unwrap());

// ==================== Candidate basenames ====================

fn all_basenames(
    id: &str,
    p3: &str,
    p4: &str,
    id_bt: &str,
    form_suffix_opt: Option<&str>,
    shiny_flag: bool,
    gender_val: Option<&str>,
) -> Vec<String> {
    let mut c: Vec<String> = Vec::with_capacity(120);
    let all_ids: [&str; 3] = [id, p3, p4];
    let pad_ids: [&str; 3] = [id, p3, p4];

    let form_info: Option<(String, Option<String>, Option<String>)> = form_suffix_opt.map(|fs| {
        let (named, code, number) = form_suffix(fs);
        (named, code.map(|s| s.to_string()), number.map(|s| s.to_string()))
    });
    let gender_code: Option<String> = gender_val.map(|g| match g.to_lowercase().as_str() {
        "female" => "f".to_string(),
        "male" => "m".to_string(),
        "f" => "f".to_string(),
        "m" => "m".to_string(),
        other => other.to_string(),
    });

    // --- 1. FORM-SPECIFIC CANDIDATES (must come first) ---
    if let Some((named, code, number)) = &form_info {
        if let Some(gc) = &gender_code {
            if shiny_flag {
                for num in all_ids {
                    c.push(format!("{}-{}-{}-s", num, named, gc));
                    c.push(format!("{}-{}-{}-shiny", num, named, gc));
                    c.push(format!("{}-{}-s-{}", num, named, gc));
                    c.push(format!("{}-{}-shiny-{}", num, named, gc));
                    c.push(format!("{}-{}-{}", num, named, gc));
                }
            }
        }
        if shiny_flag {
            for num in all_ids {
                c.push(format!("{}-{}-s", num, named));
                c.push(format!("{}-{}-shiny", num, named));
            }
        }
        if let Some(gc) = &gender_code {
            for num in all_ids {
                c.push(format!("{}-{}-{}", num, named, gc));
            }
        }
        for num in all_ids {
            c.push(format!("{}-{}", num, named));
        }
        let _ = (code, number); // emitted below in the same order as the JS implementation
    }

    // --- 1b. Bare hyphen gender/shiny candidates ---
    if let Some(gc) = &gender_code {
        if shiny_flag {
            for num in all_ids {
                c.push(format!("{}-{}-s", num, gc));
                c.push(format!("{}-{}-shiny", num, gc));
                c.push(format!("{}-s-{}", num, gc));
                c.push(format!("{}-shiny-{}", num, gc));
                c.push(format!("{}-{}", num, gc));
            }
        }
    }
    if shiny_flag {
        for num in all_ids {
            c.push(format!("{}-s", num));
            c.push(format!("{}-shiny", num));
        }
    }
    if let Some(gc) = &gender_code {
        for num in all_ids {
            c.push(format!("{}-{}", num, gc));
        }
    }

    // --- 2. Underscore-separated form-specific (SPRITES ANIMADOS) ---
    if let Some((_, Some(code), _)) = &form_info {
        if let Some(gc) = &gender_code {
            if shiny_flag {
                for n in pad_ids {
                    c.push(format!("{}_{}_{}_s", n, code, gc));
                    c.push(format!("{}_{}_{}s", n, code, gc));
                }
            }
        }
        if shiny_flag {
            for n in pad_ids {
                c.push(format!("{}_{}_s", n, code));
                c.push(format!("{}_{}s", n, code));
            }
        }
        if let Some(gc) = &gender_code {
            for n in pad_ids {
                c.push(format!("{}_{}_{}", n, code, gc));
            }
        }
        for n in pad_ids {
            c.push(format!("{}_{}", n, code));
        }
    }

    // --- 2b. Underscore gender/shiny on bare id ---
    if let Some(gc) = &gender_code {
        if shiny_flag {
            c.push(format!("{}_{}_s", id, gc));
            c.push(format!("{}_{}s", id, gc));
            c.push(format!("{}_s_{}", id, gc));
            c.push(format!("{}_{}_s", p3, gc));
            c.push(format!("{}_{}s", p3, gc));
        }
        c.push(format!("{}_{}", id, gc));
        c.push(format!("{}_{}", p3, gc));
    }
    if shiny_flag {
        c.push(format!("{}_s", id));
        c.push(format!("{}_s", p3));
    }

    // --- 3. Format 3: Appended to number (RSE, Unown, HGSS Notched Pichu) ---
    if let Some((named, _, _)) = &form_info {
        if named.chars().count() <= 3 {
            if shiny_flag {
                c.push(format!("{}{}s", id, named));
                c.push(format!("{}{}shiny", id, named));
                c.push(format!("{}{}s", p3, named));
                c.push(format!("{}{}shiny", p3, named));
            }
            c.push(format!("{}{}", id, named));
            c.push(format!("{}{}", p3, named));
        }
    }
    if shiny_flag {
        c.push(format!("{}s", id));
        c.push(format!("{}s", p3));
    }

    // --- 4. Format 5: Home 3D numbered forms ({id}-{N}, {id}-{N}-female, {id}-{N}-gmax) ---
    if let Some((_, _, Some(number))) = &form_info {
        if let Some(gc) = &gender_code {
            if shiny_flag {
                for num in all_ids {
                    c.push(format!("{}-{}-{}-s", num, number, gc));
                    c.push(format!("{}-{}-{}-shiny", num, number, gc));
                    c.push(format!("{}-{}-{}", num, number, gc));
                }
            }
        }
        if shiny_flag {
            for num in all_ids {
                c.push(format!("{}-{}-s", num, number));
                c.push(format!("{}-{}-shiny", num, number));
            }
        }
        if let Some(gc) = &gender_code {
            for num in all_ids {
                c.push(format!("{}-{}-{}", num, number, gc));
            }
        }
        for num in all_ids {
            c.push(format!("{}-{}", num, number));
        }
    }

    // Format 7: BT prefix (Battle Trozei)
    if let Some(gc) = &gender_code {
        if shiny_flag {
            c.push(format!("{}-{}-s", id_bt, gc));
            c.push(format!("{}-{}-shiny", id_bt, gc));
        }
    }
    if shiny_flag {
        c.push(format!("{}-s", id_bt));
        c.push(format!("{}-shiny", id_bt));
    }
    if let Some(gc) = &gender_code {
        c.push(format!("{}-{}", id_bt, gc));
    }
    if let Some((named, _, _)) = &form_info {
        c.push(format!("{}-{}", id_bt, named));
    }
    c.push(id_bt.to_string());

    // pm prefix (BDSP: pm0004_00_00_00_L.png)
    for num in all_ids {
        c.push(format!("pm{:0>4}_00_00_00_L", num));
    }
    // pokeicon prefix (LEGENDS ARCEUS)
    for num in all_ids {
        c.push(format!("pokeicon_l_{:0>4}_000_000_n_00000000_fn_n", num));
    }
    // conquest prefix
    for num in all_ids {
        c.push(format!("conquest-portrait__{:0>3}", num));
    }
    // BASE IDS (must come LAST)
    for num in all_ids {
        c.push(num.to_string());
    }

    c
}

// ==================== Style scanning helpers ====================

pub fn is_gender_dir(name: &str) -> bool {
    matches!(name.to_lowercase().as_str(), "male" | "female" | "macho" | "hembra")
}

pub fn parse_gender_dir_name(name: &str) -> Option<(String, String)> {
    let patterns = [
        r"(?i)^(male|female|macho|hembra)\s+(.+)$",
        r"(?i)^(.+)\s+(male|female|macho|hembra)\s*(.*)$",
    ];
    for pat in patterns {
        let re = Regex::new(pat).ok()?;
        if let Some(caps) = re.captures(name) {
            let g1 = caps.get(1).map(|m| m.as_str().to_string()).unwrap_or_default();
            let g2 = caps.get(2).map(|m| m.as_str().to_string()).unwrap_or_default();
            let g3 = caps.get(3).map(|m| m.as_str().to_string());
            let l1 = g1.to_lowercase();
            let l2 = g2.to_lowercase();
            let mut gender;
            let mut base;
            if is_gender_dir(&l1) {
                gender = l1.clone();
                base = g2.trim().to_string();
                if let Some(t) = &g3 {
                    if !t.is_empty() {
                        base.push(' ');
                        base.push_str(t.trim());
                    }
                }
            } else if is_gender_dir(&l2) {
                gender = l2.clone();
                base = g1.trim().to_string();
                if let Some(t) = &g3 {
                    if !t.is_empty() {
                        base.push(' ');
                        base.push_str(t.trim());
                    }
                }
            } else {
                continue;
            }
            base = collapse_whitespace(&base);
            if base.is_empty() {
                base = "default".to_string();
            }
            if gender == "macho" {
                gender = "male".to_string();
            } else if gender == "hembra" {
                gender = "female".to_string();
            }
            return Some((gender, base));
        }
    }
    None
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn count_sprite_files(dir: &Path) -> usize {
    if !dir.exists() {
        return 0;
    }
    fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
                .filter(|e| is_sprite_ext(&ext_lower(&e.file_name().to_string_lossy())))
                .count()
        })
        .unwrap_or(0)
}

fn detect_type(files: &[String]) -> &'static str {
    if files.iter().any(|f| ext_lower(f) == ".gif") {
        "animated"
    } else {
        "static"
    }
}

fn detect_naming_pattern(files: &[String]) -> &'static str {
    if files.is_empty() {
        return "numbered";
    }
    let sample = &files[..files.len().min(50)];
    let has_named = sample.iter().any(|f| {
        let base = Path::new(f)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let has_letter = base.chars().any(|c| c.is_alphabetic());
        let has_digit = base.chars().any(|c| c.is_ascii_digit());
        has_letter && has_digit
    });
    if has_named {
        return "named";
    }
    let has_padded = sample.iter().any(|f| {
        let base = Path::new(f)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        base.len() > 1 && base.starts_with('0') && base.chars().all(|c| c.is_ascii_digit())
    });
    if has_padded {
        return "padded";
    }
    "numbered"
}

fn detect_generations(region: &str) -> Vec<u32> {
    match region.to_lowercase().as_str() {
        "kanto" | "gen1" => vec![1],
        "johto" | "gen2" => vec![2],
        "hoenn" | "gen3" => vec![3],
        "sinnoh" | "gen4" => vec![4],
        "teselia" | "gen5" => vec![5],
        "kalos" | "gen6" => vec![6],
        "alola" | "gen7" => vec![7],
        "galar" | "gen8" => vec![8],
        "paldea" | "gen9" => vec![9],
        "todas las generaciones" => vec![1, 2, 3, 4, 5, 6, 7, 8, 9],
        "legends arceus" => vec![10],
        _ => Vec::new(),
    }
}

pub fn build_style_id(region: &str, style_name: &str) -> String {
    let slug = |s: &str| -> String {
        let lower = s.to_lowercase();
        let decomposed: String = lower.nfd().filter(|c| !is_combining_mark(*c)).collect();
        let mut out = String::new();
        let mut last_dash = false;
        for ch in decomposed.chars() {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
                out.push(ch);
                last_dash = false;
            } else if !last_dash {
                out.push('-');
                last_dash = true;
            }
        }
        out.trim_matches('-').to_string()
    };
    format!("{}-{}", slug(region), slug(style_name))
}

fn is_combining_mark(c: char) -> bool {
    let code = c as u32;
    (0x0300..=0x036F).contains(&code)
        || (0x1AB0..=0x1AFF).contains(&code)
        || (0x1DC0..=0x1DFF).contains(&code)
        || (0x20D0..=0x20FF).contains(&code)
        || (0xFE20..=0xFE2F).contains(&code)
}

fn is_form_dir(name: &str) -> bool {
    static RE_FORM_DIR: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"(?i)^(arceus|castform|deoxys|cherrim|burmy|wormadam|unown|shellos|gastrodon|rotom|kyurem|calyrex|urshifu|darmanitan|wishiwashi|oricorio|lycanroc|mimikyu|silvally|necrozma|magearna|marshadow|zebra|Meloetta|Genesect|Diancie|Hoopa|Volcanion|Type.? Null|Silvally)$").unwrap()
    });
    static RE_FRAME: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)(?:^|\s)frame\s+\d+$").unwrap());
    static RE_MF_FRAME: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^(male|female)\s+frame\s+\d+$").unwrap());
    static RE_SHINY_MF_FRAME: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^shiny\s+(male|female)\s+frame\s+\d+$").unwrap());
    RE_FORM_DIR.is_match(name) || RE_FRAME.is_match(name) || RE_MF_FRAME.is_match(name) || RE_SHINY_MF_FRAME.is_match(name)
}
