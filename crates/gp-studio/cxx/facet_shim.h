#pragma once
#include <cstdint>
#ifdef __cplusplus
extern "C" {
#endif
// Opaque handle; one engine per guitar track-channel group. The engine models
// six strings shared across the channels it is fed (channels are 1-based in
// the Facet API). Create one handle per GP track that should sound through
// Facet; give each handle its own channel numbering starting at 1.
typedef struct FacetHandle FacetHandle;

// Allocate an engine and prepare it for `sample_rate`. The six open strings
// default to standard tuning E2 A2 D3 G3 B3 E4 (40 45 50 55 59 64).
FacetHandle* facet_create(double sample_rate);
// Set the open MIDI note of string `s` (0 = lowest). Call before notes.
void facet_set_tuning(FacetHandle* h, int string_index, int open_midi);
// 1 = standard sustain model, 0 = legacy. Default 1.
void facet_set_legacy_sustain(FacetHandle* h, int enabled);
// Pitch-bend range in semitones for the 14-bit wheel (engine default is 2;
// the host maps GPIF bends for 12 semitones, so it sets 12).
void facet_set_bend_range(FacetHandle* h, int semitones);
// Pluck a note on an explicit string (`target` 0..5, 0 = lowest) or let the
// engine choose (-1). `channel` is 1-based (1..16). Returns the chosen
// string index or -1 when the note is unplayable on this tuning.
int facet_on(FacetHandle* h, int channel, int note, float velocity, int target, int join, float slide_ms, int tapped, int muted);
// Release a note. Note -1 releases every note on the channel.
void facet_off(FacetHandle* h, int channel, int note, float release_velocity, int target);
// Standard 14-bit pitch wheel (8192 = centre) on a 1-based channel.
void facet_pitch_wheel(FacetHandle* h, int channel, int value);
// Immediately silence one channel's voices (all-notes-off semantics).
void facet_silence(FacetHandle* h, int channel);
// Render `frames` mono samples into `out` (caller zeroes if it wants silence
// mixed in). Mono DI signal: the Rust host pans/copies it to stereo.
void facet_render(FacetHandle* h, float* out, int frames);
void facet_destroy(FacetHandle* h);
#ifdef __cplusplus
}
#endif
