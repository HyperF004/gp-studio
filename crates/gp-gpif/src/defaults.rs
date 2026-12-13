//! What Guitar Pro writes when it *creates* a track, as opposed to copies one.
//!
//! insert_track used to clone a template track out of the same score, which
//! inherits that track's instrument, colour, RSE chain and default layout - fine
//! for "duplicate", wrong for "add a track", because Guitar Pro starts a new track
//! from its own defaults.
//!
//! Those defaults are in samples/Empty.gp: the document Guitar Pro 8.1.1.17 writes
//! for File > New (one track, four empty bars). Its <Track> element is what the
//! "add track" path produces for an e-guitar-less, untouched track, so it is
//! embedded here verbatim:
//!
//!   Name "Steel Guitar", ShortName "s.guit.", Color 237 116 116,
//!   SystemsDefautLayout 3, SystemsLayout "3 1", AutoBrush on, PalmMute 0.3,
//!   AutoAccentuation 0.2, PlayingStyle StringedPick, UseOneChannelPerString,
//!   IconId 1, InstrumentSet steelGuitar (LineCount 5, one pitched Element),
//!   Transpose chromatic 0 / octave -1, RSE ChannelStrip E56 with 16 parameters
//!   and two DSPParam automations at bar 0, ForcedSound -1, one "Steel Mart"
//!   sound with MIDI program 25 and its effect chain, MidiConnection 0/0/1,
//!   PlaybackState Default, AudioEngineState RSE, one empty lyric line, one Staff.
//!
//! [推断] "the defaults of a new document" == "the defaults of a new track in an
//! existing document". The two paths could differ (a new track in a song with
//! other tracks might inherit the score's tuning or layout), and this project has
//! not measured that: the default document is 4 bars, so <SystemsLayout>3 1</...>
//! is the only layout value ever observed for it.
//!
//! The only id this element carries is its own; the <Effect id=".."> values inside
//! <EffectChain> are effect *type* names (E30_EqGEq, M07_DynamicClassicDynamic,
//! M04_StudioReverbRoomAmbience), which is how Guitar Pro writes them, so nothing
//! else has to be renamed.

use crate::model::Id;

/// The <Track> element of samples/Empty.gp, verbatim.
pub const DEFAULT_TRACK_GPIF: &str = r#"<Track id="0">
<Name><![CDATA[Steel Guitar]]></Name>
<ShortName><![CDATA[s.guit.]]></ShortName>
<Color>237 116 116</Color>
<SystemsDefautLayout>3</SystemsDefautLayout>
<SystemsLayout>3 1</SystemsLayout>
<AutoBrush />
<PalmMute>0.3</PalmMute>
<AutoAccentuation>0.2</AutoAccentuation>
<PlayingStyle>StringedPick</PlayingStyle>
<UseOneChannelPerString />
<IconId>1</IconId>
<InstrumentSet>
<Name>Steel Guitar</Name>
<Type>steelGuitar</Type>
<LineCount>5</LineCount>
<Elements>
<Element>
<Name>Pitched</Name>
<Type>pitched</Type>
<SoundbankName></SoundbankName>
<Articulations>
<Articulation>
<Name></Name>
<StaffLine>0</StaffLine>
<Noteheads>noteheadBlack noteheadHalf noteheadWhole</Noteheads>
<TechniquePlacement>outside</TechniquePlacement>
<TechniqueSymbol></TechniqueSymbol>
<InputMidiNumbers></InputMidiNumbers>
<OutputRSESound></OutputRSESound>
<OutputMidiNumber>0</OutputMidiNumber>
</Articulation>
</Articulations>
</Element>
</Elements>
</InstrumentSet>

<Transpose>
<Chromatic>0</Chromatic>
<Octave>-1</Octave>
</Transpose>
<RSE>
<ChannelStrip version="E56">
<Parameters>0.5 0.5 0.5 0.5 0.5 0.5 0.5 0.5 0.5 0 0.5 0.5 0.795 0.5 0.5 0.5</Parameters>
<Automations>
<Automation>
<Type>DSPParam_11</Type>
<Linear>false</Linear>
<Bar>0</Bar>
<Position>0</Position>
<Visible>true</Visible>
<Value>0.5</Value>
</Automation>
<Automation>
<Type>DSPParam_12</Type>
<Linear>false</Linear>
<Bar>0</Bar>
<Position>0</Position>
<Visible>true</Visible>
<Value>0.795</Value>
</Automation>
</Automations>
</ChannelStrip>
</RSE>
<ForcedSound>-1</ForcedSound>
<Sounds>
<Sound>
<Name><![CDATA[Steel Mart]]></Name>
<Label><![CDATA[Steel Mart]]></Label>
<Path>Stringed/Acoustic Guitars/Steel Guitar</Path>
<Role>Factory</Role>
<MIDI>
<LSB>0</LSB>
<MSB>0</MSB>
<Program>25</Program>
</MIDI>
<RSE>
<SoundbankPatch>D-Steel</SoundbankPatch>
<ElementsSettings>
</ElementsSettings>
<Pickups>
<OverloudPosition>0</OverloudPosition>
<Volumes>1 1</Volumes>
<Tones>1 1</Tones>
</Pickups>
<EffectChain>
<Effect id="E30_EqGEq">
<Parameters>0.5 0.5 0.5 0.5 0.5 0.5 0.5 0.685714</Parameters>
</Effect>
<Effect id="M07_DynamicClassicDynamic">
<Parameters>0.5 0.5 1</Parameters>
</Effect>
<Effect id="M04_StudioReverbRoomAmbience">
<Parameters>1 0.43 0.4 0.5 0.2</Parameters>
</Effect>
</EffectChain>
</RSE>
</Sound>
</Sounds>
<MidiConnection>
<Port>0</Port>
<PrimaryChannel>0</PrimaryChannel>
<SecondaryChannel>1</SecondaryChannel>
<ForeOneChannelPerString>false</ForeOneChannelPerString>
</MidiConnection>
<PlaybackState>Default</PlaybackState>
<AudioEngineState>RSE</AudioEngineState>
<Lyrics dispatched="true">
<Line>
<Text><![CDATA[]]></Text>
<Offset>0</Offset>
</Line>
<Line>
<Text><![CDATA[]]></Text>
<Offset>0</Offset>
</Line>
<Line>
<Text><![CDATA[]]></Text>
<Offset>0</Offset>
</Line>
<Line>
<Text><![CDATA[]]></Text>
<Offset>0</Offset>
</Line>
<Line>
<Text><![CDATA[]]></Text>
<Offset>0</Offset>
</Line>
</Lyrics>
<Staves>
<Staff>
<Properties>
<Property name="CapoFret">
<Fret>0</Fret>
</Property>
<Property name="FretCount">
<Number>24</Number>
</Property>
<Property name="PartialCapoFret">
<Fret>0</Fret>
</Property>
<Property name="PartialCapoStringFlags">
<Bitset>000000</Bitset>
</Property>
<Property name="Tuning">
<Pitches>40 45 50 55 59 64</Pitches>
<Flat></Flat>
<Instrument>Guitar</Instrument>
<Label><![CDATA[]]></Label>
<LabelVisible>true</LabelVisible>
</Property>
<Property name="ChordCollection">
<Items/>

</Property>
<Property name="ChordWorkingSet">
<Items/>

</Property>
<Property name="DiagramCollection">
<Items/>

</Property>
<Property name="DiagramWorkingSet">
<Items/>

</Property>
<Property name="TuningFlat">
<Enable />
</Property>
<Name><![CDATA[Standard]]></Name>
</Properties>
</Staff>
</Staves>
<Automations>
<Automation>
<Type>Sound</Type>
<Linear>false</Linear>
<Bar>0</Bar>
<Position>0</Position>
<Visible>true</Visible>
<Value><![CDATA[Stringed/Acoustic Guitars/Steel Guitar;Steel Mart;Factory]]></Value>
</Automation>
</Automations>
</Track>"#;

/// How many staves the default track declares (one <Staff>).
pub const DEFAULT_TRACK_STAVES: usize = 1;

/// The default track element, with its id set to id.
pub fn default_track(id: Id) -> Vec<u8> {
    // The template starts with <Track id="0">; only that id changes.
    let owned = format!("<Track id={}{}{}>", QUOTE, id, QUOTE);
    let from = format!("<Track id={}0{}>", QUOTE, QUOTE);
    let body = DEFAULT_TRACK_GPIF.replacen(&from, &owned, 1);
    debug_assert!(body.starts_with(&owned), "the template keeps its shape");
    body.into_bytes()
}

/// A double quote, spelled once so the assertions above stay readable.
const QUOTE: char = '\u{22}';

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_track_is_one_staff_and_carries_no_foreign_id() {
        assert_eq!(DEFAULT_TRACK_STAVES, 1);
        assert_eq!(DEFAULT_TRACK_GPIF.matches("<Staff>").count(), 1);
        assert!(DEFAULT_TRACK_GPIF.matches("<Track ").count() == 1);
        // the only attribute called id is the Track's own; the rest are effect types
        let renamed = String::from_utf8(default_track(7)).unwrap();
        assert!(
            renamed.starts_with(&format!("<Track id={QUOTE}7{QUOTE}>")),
            "{renamed:.40}"
        );
        assert_eq!(renamed.matches("id=").count(), DEFAULT_TRACK_GPIF.matches("id=").count());
    }
}
