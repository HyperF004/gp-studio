// C ABI shim over the sonform-facet physical-modeling guitar engine
// (FacetEngine.h and friends, vendored under facet/).
//
// Copyright (C) 2026 WTdusk and contributors. Licensed under the GNU
// Affero General Public License v3.0 only. See facet/LICENSE.md.
#include "facet_shim.h"
#include "facet/FacetEngine.h"
#include <new>

struct FacetHandle { FacetEngine engine; };

static FacetHandle* as_handle(FacetHandle* h) { return h; }

// Alternate tunings and extended-range scores can exceed a modelled string.
static int playableTarget(FacetHandle* h, int target, int note) {
    if (target < 0 || target >= 6) return -1;
    const int fret = note - h->engine.stringOpenMidi(target);
    return fret >= h->engine.currentCapo() && fret <= 24 ? target : -1;
}

extern "C" {

FacetHandle* facet_create(double sample_rate) {
    auto* h = new (std::nothrow) FacetHandle();
    if (!h) return nullptr;
    h->engine.prepare(sample_rate);
    // The vendored engine defaults to FACGCE-ish open strings
    // {41,45,48,55,60,64}; GP guitars are standard tuning, so retune here.
    static const int kStandard[6] = {40, 45, 50, 55, 59, 64};
    for (int s = 0; s < 6; ++s) h->engine.setStringTuning(s, kStandard[s]);
    return h;
}

void facet_set_tuning(FacetHandle* h, int string_index, int open_midi) {
    if (h && string_index >= 0 && string_index < 6) h->engine.setStringTuning(string_index, open_midi);
}

void facet_set_legacy_sustain(FacetHandle* h, int enabled) {
    if (h) h->engine.setLegacySustain(enabled != 0);
}

void facet_set_bend_range(FacetHandle* h, int semitones) {
    if (h) h->engine.setBendRange(semitones);
}

int facet_on(FacetHandle* h, int channel, int note, float velocity, int target, int join, float slide_ms, int tapped, int muted) {
    if (!h || channel < 1 || channel > 16) return -1;
    return h->engine.scoreOn(channel, note, velocity, playableTarget(h, target, note),
                             join, slide_ms, tapped, muted);
}

void facet_off(FacetHandle* h, int channel, int note, float release_velocity, int target) {
    if (!h) return;
    h->engine.off(channel, note, release_velocity, false, playableTarget(h, target, note));
}

void facet_pitch_wheel(FacetHandle* h, int channel, int value) {
    if (!h || channel < 1 || channel > 16) return;
    h->engine.pitchWheel(channel, value);
}

void facet_silence(FacetHandle* h, int channel) {
    if (!h || channel < 1 || channel > 22) return;
    h->engine.silence(channel);
}

void facet_render(FacetHandle* h, float* out, int frames) {
    if (!h || !out || frames <= 0) return;
    for (int i = 0; i < frames; ++i) out[i] = h->engine.tick();
}

void facet_destroy(FacetHandle* h) { delete h; }

} // extern "C"
