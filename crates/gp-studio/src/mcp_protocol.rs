//! Shared tool definitions. The desktop validates even when a client skips validation.
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value as V};
use std::path::PathBuf;
pub const MAX_REQUEST: usize = 8 << 20;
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
    let mut tools=vec![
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
 ];
    let mut edit = tools.iter().find(|t| t["name"] == "edit_tab").unwrap()["inputSchema"].clone();
    edit["properties"]
        .as_object_mut()
        .unwrap()
        .remove("revision");
    edit["required"] = json!(["track", "measure", "action"]);
    let mut note = edit["properties"].clone();
    note.as_object_mut().unwrap().retain(|k, _| {
        matches!(
            k.as_str(),
            "string"
                | "fret"
                | "left"
                | "right"
                | "muted"
                | "palm"
                | "ring"
                | "tap"
                | "vibrato"
                | "short"
        )
    });
    note["string"] = int(1, 32);
    note["tie"] = b.clone();
    note["hopo"] = b.clone();
    note["slide"] = json!({"type":"integer","enum":[1,2,4,8,16,32],"description":"Shift, legato, out down/up, in below/above respectively"});
    note["bend"] = json!({"type":"array","minItems":3,"maxItems":3,"items":int(0,300),"description":"Origin, middle, destination. 100 = whole tone"});
    let obj = |props: V, required: &[&str]| json!({"type":"object","properties":props,"required":required,"additionalProperties":false});
    let array = |item: V, min: usize, max: usize| json!({"type":"array","items":item,"minItems":min,"maxItems":max});
    let text = json!({"type":"string","maxLength":256});
    let beat = obj(
        json!({"denominator":edit["properties"]["denominator"],"dots":int(0,2),"tuplet":array(int(1,32),2,2),"notes":array(obj(note,&["string","fret"]),0,32),"text":text,"lyrics":text,"dynamic":{"type":"string","enum":["PPP","PP","P","MP","MF","F","FF","FFF"]}}),
        &["denominator", "notes"],
    );
    let measures = array(obj(json!({"beats":array(beat,1,128)}), &["beats"]), 1, 2048);
    let track = obj(
        json!({"name":{"type":"string","maxLength":64},"program":{"type":"integer","enum":[24,25,26,27,28,29,30,33,34]},"tuning":array(int(0,127),4,7),"measures":measures}),
        &["name", "measures"],
    );
    let path = json!({"type":"string","maxLength":1024});
    tools.extend([
 tool("import_score","Create an unsaved GP8 from equal-length string tracks. Max 32768 notes/rests total, 8 MiB request. Guitar (6 strings by default, 7 for program 27-30), bass (program 33/34, 4 or 5). Tuning low to high. String 1 highest. Empty notes = rest. tie links to next beat. Tuplet [played,in_time_of]. Refuses unsaved edits.",json!({"revision":rev,"title":text,"bpm":int(20,300),"numerator":int(1,32),"denominator":edit["properties"]["denominator"],"tracks":array(track,1,16)}),&["revision","tracks"],false),
 tool("batch_edit","Apply edit_tab operations sequentially as one undoable change. Supply revision only at top level. Use import_score or replace_measures for large passages.",json!({"revision":rev,"operations":array(edit,1,256)}),&["revision","operations"],false),
 tool("replace_measures","Overwrite consecutive measures in one track and voice starting at 1-based measure, without inserting bars. Same beats as import_score. Include both ends of ties.",json!({"revision":rev,"track":idx,"voice":int(1,4),"measure":idx,"measures":measures}),&["revision","track","measure","measures"],false),
 tool("open_score","Open an existing local .gp or .gpif using an absolute path. Refuses unsaved edits.",json!({"revision":rev,"path":path}),&["revision","path"],false),
 tool("save_score","Save current score to a NEW absolute local path with same extension (.gp or .gpif). Never overwrites.",json!({"revision":rev,"path":path}),&["revision","path"],false)
 ]);
    tools
}
pub fn validate(name: &str, a: &V) -> Result<bool> {
    let tool = tools()
        .into_iter()
        .find(|t| t["name"] == name)
        .context("Unknown tool")?;
    let schema = &tool["inputSchema"];
    validate_object(schema, a)?;
    Ok(tool["annotations"]["readOnlyHint"] == true)
}
fn validate_object(schema: &V, a: &V) -> Result<()> {
    let fields = a.as_object().context("Expected arguments object")?;
    for k in schema["required"].as_array().unwrap() {
        let key = k.as_str().unwrap();
        ensure!(fields.contains_key(key), "Missing {key}")
    }
    for (k, v) in fields {
        let rule = &schema["properties"][k];
        check_value(rule, v).map_err(|e| anyhow::anyhow!("{k}: {e}"))?;
    }
    Ok(())
}
fn check_value(rule: &V, v: &V) -> Result<()> {
    let ok = match rule["type"].as_str() {
        Some("object") => return validate_object(rule, v),
        Some("array") => {
            let values = v.as_array().context("Expected array")?;
            let len = values.len() as u64;
            ensure!(
                (rule["minItems"].as_u64().unwrap()..=rule["maxItems"].as_u64().unwrap())
                    .contains(&len),
                "Invalid item count"
            );
            for (i, item) in values.iter().enumerate() {
                check_value(&rule["items"], item)
                    .map_err(|e| anyhow::anyhow!("item {}: {e}", i + 1))?;
            }
            true
        }
        Some("boolean") => v.is_boolean(),
        Some("string") => v.as_str().is_some_and(|s| {
            s.chars().count() <= rule["maxLength"].as_u64().unwrap_or(256) as usize
                && !s.chars().any(char::is_control)
        }),
        Some(ty @ ("number" | "integer")) => {
            (ty == "number" || v.is_u64())
                && v.as_f64().is_some_and(|x| {
                    x >= rule["minimum"].as_f64().unwrap_or(f64::MIN)
                        && x <= rule["maximum"].as_f64().unwrap_or(f64::MAX)
                })
        }
        _ => bail!("Unknown argument"),
    };
    ensure!(
        ok && rule["enum"].as_array().is_none_or(|vs| vs.contains(v)),
        "Invalid value"
    );
    Ok(())
}
