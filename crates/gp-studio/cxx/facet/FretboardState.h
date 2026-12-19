#pragma once
#include <array>
#include <atomic>
#include <cstdint>

// Entries are indexed by the engine's LegatoMode (also used in UI telemetry).
inline constexpr std::array<int, 3> legatoKeys{23, 24, 25};
inline constexpr int holdHammerKey = 12, holdSlideKey = 13;
inline constexpr bool isHoldLegatoKey(int note) noexcept
{
    return note == holdHammerKey || note == holdSlideKey;
}
inline constexpr std::array<const char*, 3> legatoNames{"Off", "Hammer / Pull", "Legato slide"};
inline int legatoForKey(int note) noexcept
{
    for (int i = 0; i < static_cast<int>(legatoKeys.size()); ++i)
        if (note == legatoKeys[i]) return i;
    // Older sessions select the same slide mode with their original keyswitch.
    if ((note >= 14 && note <= 18) || note == 120) return 2;
    return -1;
}

inline constexpr int strumDownNote = 21;
inline constexpr int strumUpNote = 22;

inline constexpr bool isSingleNoteKeyswitch(int action) noexcept
{
    return (action >= holdHammerKey && action <= 20) || (action >= 23 && action <= 25)
        || (action >= 28 && action <= 35) || action == 120;
}

// Internal string indices run from the lowest string (0) to the highest (5).
inline int midiGuitarString(int channel, bool lowStringFirst) noexcept
{
    return lowStringFirst ? channel - 1 : 6 - channel;
}

struct FretboardStringView
{
    int activeFret = -1;
    int slideFromFret = -1;
    bool held = false;
    float level = 0.f;
    float bendSemitones = 0.f;
    float slideProgress = 0.f;
    uint32_t pressedMask = 0;
};

struct FretboardSnapshot
{
    std::array<FretboardStringView, 6> strings{};
    std::array<int, 6> openMidi{};
    int selectedString = -1;
    int articulation = 0; // 0: hostControl, 1: sustain, 2: palmMute, 3: tapping
    int legatoMode = 1;   // 0: off, 1: hammerPull, 2: slide
    int baseLegatoMode = 1;
    int heldLegatoKey = -1;
    int handPosition = 0; // 0..20 (0 = open position)
    int capoFret = 0;     // 0 = off, 1..12 = physical capo fret
    float slideMs = 0.f;
    float outputPeak = 0.f;
    int lastString = -1;
    int lastFret = -1;
    int lastNote = -1;
    int lastCcNum = -1;
    int lastCcVal = 0;
};

struct AtomicFretboardState
{
    struct AtomicString
    {
        std::atomic<int> activeFret{-1};
        std::atomic<int> slideFromFret{-1};
        std::atomic<bool> held{false};
        std::atomic<float> level{0.f};
        std::atomic<float> bendSemitones{0.f};
        std::atomic<float> slideProgress{0.f};
        std::atomic<uint32_t> pressedMask{0};
    };

    std::array<AtomicString, 6> strings{};
    std::array<std::atomic<int>, 6> openMidi{};
    std::atomic<int> selectedString{-1};
    std::atomic<int> articulation{0};
    std::atomic<int> legatoMode{1};
    std::atomic<int> baseLegatoMode{1};
    std::atomic<int> heldLegatoKey{-1};
    std::atomic<int> handPosition{0};
    std::atomic<int> capoFret{0};
    std::atomic<float> slideMs{0.f};
    std::atomic<float> outputPeak{0.f};
    std::atomic<int> lastString{-1};
    std::atomic<int> lastFret{-1};
    std::atomic<int> lastNote{-1};
    std::atomic<int> lastCcNum{-1};
    std::atomic<int> lastCcVal{0};

    void storeString(int index, const FretboardStringView& view) noexcept
    {
        auto& dst = strings[static_cast<size_t>(index)];
        dst.activeFret.store(view.activeFret, std::memory_order_relaxed);
        dst.slideFromFret.store(view.slideFromFret, std::memory_order_relaxed);
        dst.held.store(view.held, std::memory_order_relaxed);
        dst.level.store(view.level, std::memory_order_relaxed);
        dst.bendSemitones.store(view.bendSemitones, std::memory_order_relaxed);
        dst.slideProgress.store(view.slideProgress, std::memory_order_relaxed);
        dst.pressedMask.store(view.pressedMask, std::memory_order_relaxed);
    }

    FretboardSnapshot load() const noexcept
    {
        FretboardSnapshot snap;
        for (size_t i = 0; i < 6; ++i)
        {
            const auto& src = strings[i];
            snap.strings[i].activeFret = src.activeFret.load(std::memory_order_relaxed);
            snap.strings[i].slideFromFret = src.slideFromFret.load(std::memory_order_relaxed);
            snap.strings[i].held = src.held.load(std::memory_order_relaxed);
            snap.strings[i].level = src.level.load(std::memory_order_relaxed);
            snap.strings[i].bendSemitones = src.bendSemitones.load(std::memory_order_relaxed);
            snap.strings[i].slideProgress = src.slideProgress.load(std::memory_order_relaxed);
            snap.strings[i].pressedMask = src.pressedMask.load(std::memory_order_relaxed);
            snap.openMidi[i] = openMidi[i].load(std::memory_order_relaxed);
        }
        snap.selectedString = selectedString.load(std::memory_order_relaxed);
        snap.articulation = articulation.load(std::memory_order_relaxed);
        snap.legatoMode = legatoMode.load(std::memory_order_relaxed);
        snap.baseLegatoMode = baseLegatoMode.load(std::memory_order_relaxed);
        snap.heldLegatoKey = heldLegatoKey.load(std::memory_order_relaxed);
        snap.handPosition = handPosition.load(std::memory_order_relaxed);
        snap.capoFret = capoFret.load(std::memory_order_relaxed);
        snap.slideMs = slideMs.load(std::memory_order_relaxed);
        snap.outputPeak = outputPeak.load(std::memory_order_relaxed);
        snap.lastString = lastString.load(std::memory_order_relaxed);
        snap.lastFret = lastFret.load(std::memory_order_relaxed);
        snap.lastNote = lastNote.load(std::memory_order_relaxed);
        snap.lastCcNum = lastCcNum.load(std::memory_order_relaxed);
        snap.lastCcVal = lastCcVal.load(std::memory_order_relaxed);
        return snap;
    }
};
