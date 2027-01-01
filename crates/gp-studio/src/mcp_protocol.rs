//! Shared tool definitions. The desktop validates even when a client skips validation.
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value as V};
use std::path::PathBuf;
pub fn endpoint() -> Result<PathBuf> {
    let root = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_RUNTIME_DIR"))
        .context("No per-user runtime directory")?;
    Ok(PathBuf::from(root)
        .join("GPStudio")
        .join("mcp-session.json"))
}
fn int(lo: u64, hi: u64) -> V {
    json!({"type":"integer","minimum":lo,"maximum":hi})
}
fn number(lo: f64, hi: f64) -> V {
    json!({"type":"number","minimum":lo,"maximum":hi})
}
fn tool(name: &str, desc: &str, props: V, required: &[&str], read: bool) -> V {
    json!({"name":name,"description":desc,"inputSchema":{"type":"object","properties":props,"required":required,"additionalProperties":false},"annotations":{"readOnlyHint":read,"destructiveHint":!read,"openWorldHint":false}})
}
pub fn tools() -> Vec<V> {
    let b = json!({"type":"boolean"});
    let unit = number(0., 1.);
    let rev = json!({"type":"string","description":"Latest revision from studio_status or previous edit"});
    let idx = int(1, 100000);
    let hand = json!({"type":"string","enum":["","P","I","M","A","C"]});
    vec![
 tool("studio_status","Inspect the active GP Studio window, score revision, playback, tracks, tunings (low to high), permissions and settings.",json!({}),&[],true),
 tool("read_measures","Read up to 8 measures. All indices start at 1. String 1 is highest. Durations are quarter-note units.",json!({"track":idx,"measure":idx,"count":int(1,8),"voice":int(1,4)}),&["track","measure"],true),
 tool("set_settings","Patch practice, display, smart mix and guitar settings. Speed and zoom are ratios. App preferences persist.",json!({
 "volume":unit,"speed":number(0.3,1.7),"zoom":number(0.5,4.),"follow":b,"metro":b,"sound":b,"strum":b,
 "metro_volume":unit,"show_chords":b,"recognize_chords":b,"chord_diagrams":b,"auto_mix":b,"auto_mix_amount":unit,"overtone_amount":unit,"steel_string_amount":unit,"pick_noise_amount":unit,"facet_gain_db":number(-12.,12.)}),&[],false),
 tool("set_track","Patch one track. Pan 0 left, 0.5 center, 1 right. Supply tuning alone for an undoable GP8/GPIF retune: open MIDI keys in existing low-to-high string order, without capo. Preserves frets and updates pitches.",json!({"revision":rev,"track":idx,"tuning":{"type":"array","minItems":1,"maxItems":32,"items":int(0,127)},"activate":{"type":"boolean","enum":[true]},"staff":{"type":"string","enum":["Auto","Tab","Dual","Notation"]},"mute":b,"solo":b,"volume":unit,"pan":unit}),&["revision","track"],false),
 tool("transport","Control playback. Seek requires seconds.",json!({"action":{"type":"string","enum":["play","pause","seek"]},"seconds":number(0.,86400.)}),&["action"],false),
 tool("new_score","Create a blank GP8 document in memory. Refuses dirty documents.",json!({"revision":rev}),&["revision"],false),
 tool("edit_tab","One undoable GP8/GPIF edit. All indices 1-based. beat is event index, string 1 highest. put requires string and fret, delete/bend require string. tie/untie connect/disconnect the specified string to the next event in this voice (same fret, across barlines). Both notes must exist. duration requires denominator (resets tuplets), tempo requires bpm, lyrics/text require text. Insert after target. Read back after edits.",json!({
 "revision":rev,"track":idx,"measure":idx,"voice":int(1,4),"beat":idx,"string":int(1,32),
 "action":{"type":"string","enum":["put","tie","untie","delete","rest","duration","insert_rest","remove_beat","insert_bar","remove_bar","tempo","bend_half","bend_full","lyrics","text"]},
 "fret":int(0,36),"denominator":{"type":"integer","enum":[1,2,4,8,16,32,64]},"dots":int(0,2),"bpm":int(20,300),
 "text":{"type":"string","maxLength":256},"left":hand,"right":hand,"muted":b,"palm":b,"ring":b,"tap":b,"vibrato":b,"short":b
 }),&["revision","track","measure","action"],false),
 tool("history","Undo or redo a score edit, including manual edits.",json!({"revision":rev,"action":{"type":"string","enum":["undo","redo"]}}),&["revision","action"],false),
 tool("save_copy","Ask the user to choose a new file via GP Studio. No overwrite. Wait for user.",json!({"revision":rev}),&["revision"],false),
 ]
}
pub fn validate(name: &str, a: &V) -> Result<bool> {
    let tool = tools()
        .into_iter()
        .find(|t| t["name"] == name)
        .context("Unknown tool")?;
    let schema = &tool["inputSchema"];
    let fields = a.as_object().context("Expected arguments object")?;
    for k in schema["required"].as_array().unwrap() {
        let key = k.as_str().unwrap();
        ensure!(fields.contains_key(key), "Missing {key}")
    }
    for (k, v) in fields {
        let rule = &schema["properties"][k];
        let ok = match rule["type"].as_str() {
            Some("array") => v.as_array().is_some_and(|values| {
                let len = values.len() as u64;
                len >= rule["minItems"].as_u64().unwrap()
                    && len <= rule["maxItems"].as_u64().unwrap()
                    && values.iter().all(|item| item.as_u64().is_some_and(|n|
                        n >= rule["items"]["minimum"].as_u64().unwrap()
                            && n <= rule["items"]["maximum"].as_u64().unwrap()))
            }),
            Some("boolean") => v.is_boolean(),
            Some("string") => v
                .as_str()
                .is_some_and(|s| s.chars().count() <= 256 && !s.chars().any(char::is_control)),
            Some(ty @ ("number" | "integer")) => {
                (ty == "number" || v.is_u64())
                    && v.as_f64().is_some_and(|x| {
                        x >= rule["minimum"].as_f64().unwrap_or(f64::MIN)
                            && x <= rule["maximum"].as_f64().unwrap_or(f64::MAX)
                    })
            }
            _ => bail!("Unknown argument {k}"),
        };
        ensure!(
            ok && rule["enum"].as_array().is_none_or(|vs| vs.contains(v)),
            "Invalid {k}"
        )
    }
    Ok(tool["annotations"]["readOnlyHint"] == true)
}
