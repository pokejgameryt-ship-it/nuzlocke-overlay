//! Shared team-resolution helpers for manual mode and the overlay API.

use crate::fakemon;
use crate::sprites::ResolveOptions;
use crate::state::{prefix_team, AppState};
use serde_json::{json, Value};

fn encode_uri_component(s: &str) -> String {
    urlencoding::encode(s).into_owned()
}

/// Resolves a manual team with RELATIVE sprite URLs (like set-manual-team does
/// before prefixing, and /api/team manual mode before prefixing).
pub fn build_manual_team(state: &AppState, project: &Value, raw: &[Value]) -> Vec<Value> {
    let sprite_style = project.get("spriteStyle").and_then(|v| v.as_str()).unwrap_or("");
    let sprite_style_path = project.get("spriteStylePath").and_then(|v| v.as_str()).unwrap_or("");
    let style_id = if sprite_style.is_empty() {
        None
    } else {
        Some(sprite_style.to_string())
    };
    let fakemon_meta = fakemon::load_meta(&state.paths);

    let mut team: Vec<Value> = raw
        .iter()
        .map(|entry| {
            if entry.is_null() {
                return json!({"speciesId": 0, "nickname": "", "isShiny": false, "level": 0, "form": null, "spriteUrl": null});
            }
            let species_id = entry.get("speciesId").and_then(|v| v.as_i64()).unwrap_or(0);
            let entry_form: Value = match entry.get("form") {
                Some(Value::String(s)) if !s.is_empty() => Value::String(s.clone()),
                Some(Value::Number(n)) if n.as_i64().unwrap_or(0) != 0 => Value::String(n.to_string()),
                _ => Value::Null,
            };
            let mut sprite_url: Option<String> = None;
            if species_id <= -2000 {
                if let Some(f) = fakemon_meta
                    .iter()
                    .find(|e| e.get("id").and_then(|v| v.as_i64()) == Some(species_id))
                {
                    if let Some(file) = f.get("spriteFile").and_then(|v| v.as_str()) {
                        sprite_url = Some(format!("/fakemon/{}", encode_uri_component(file)));
                    }
                }
            } else if species_id != 0 && species_id != -1 {
                let opts = ResolveOptions {
                    form: ResolveOptions::form_from_value(entry.get("form")),
                    shiny: false,
                    gender: None,
                    style_id: style_id.clone(),
                };
                let target_species = if species_id == -2 { 0 } else { species_id };
                sprite_url = state
                    .sprites
                    .resolve(Some(sprite_style_path), target_species, &opts);
            }
            let nickname = entry
                .get("nickname")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            json!({
                "speciesId": species_id,
                "nickname": nickname,
                "isShiny": false,
                "level": 0,
                "form": entry_form,
                "spriteUrl": sprite_url,
            })
        })
        .collect();

    while team.len() < 6 {
        team.push(json!({"speciesId": 0, "nickname": "", "isShiny": false, "level": 0, "form": null, "spriteUrl": null}));
    }

    let use_placeholder = project.get("usePlaceholder").and_then(|v| v.as_bool()).unwrap_or(false);
    if use_placeholder {
        let ph = state.sprites.resolve(
            Some(sprite_style_path),
            0,
            &ResolveOptions {
                form: None,
                shiny: false,
                gender: None,
                style_id: style_id.clone(),
            },
        );
        if let Some(ph_url) = ph {
            for slot in team.iter_mut().take(6) {
                let no_sprite = slot.get("spriteUrl").map(|v| v.is_null()).unwrap_or(true);
                if no_sprite {
                    if let Some(obj) = slot.as_object_mut() {
                        obj.insert("spriteUrl".to_string(), Value::String(ph_url.clone()));
                        obj.insert("isPlaceholder".to_string(), Value::Bool(true));
                    }
                }
            }
        }
    }

    team
}

/// Manual team as returned by /api/team and get-team (absolute sprite URLs).
pub fn manual_team_for_project(state: &AppState, project: &Value) -> Vec<Value> {
    let raw: Vec<Value> = project
        .get("manualTeam")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let team = build_manual_team(state, project, &raw);
    prefix_team(team, state.overlay_port())
}
