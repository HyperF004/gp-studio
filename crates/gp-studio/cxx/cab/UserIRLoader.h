// Adapted for GP Studio from WTdusk/WT-Duskboard (AGPL-3.0), 2026-12-20.
#pragma once
#include "MorphConvolver.h"
#include <array>
#include <filesystem>
#include <memory>

namespace pedal {

// Real-time zero-latency user WAV impulse response loader with automatic
// resampling to the device rate, mono/stereo/true-stereo support, and post-IR shaping.
class UserIRLoader {
  public:
    struct Controls {
        float lowCutNorm = 0.f;  // 0..1 -> 20 Hz..500 Hz (0 = off)
        float highCutNorm = 1.f; // 0..1 -> 1.5 kHz..20 kHz (1 = off)
        float mix = 1.f;         // 0..1
        bool phaseInvert = false;
    };

    explicit UserIRLoader(int rate) : deviceRate(rate) {}
    void reset() noexcept;
    void loadPreset(int model);
    ~UserIRLoader();

    // Load a user WAV file off the audio thread. Empty path clears the IR (pass-through).
    void load(const std::filesystem::path &wavFile);
    void clear();

    bool isLoaded() const { return convolver != nullptr; }
    double tailSeconds() const;
    int sourceSampleRate() const { return srcRate; }
    int sourceChannels() const { return srcChannels; }
    int irSamples() const { return irLength; }

    void process(const float *inL, const float *inR, float *outL, float *outR, int count,
                 const Controls &controls) noexcept;

  private:
    int deviceRate;
    void prepare(std::vector<std::vector<float>> audio, int sampleRate);
    struct Biquad {
        float b0 = 1.f, b1 = 0.f, b2 = 0.f, a1 = 0.f, a2 = 0.f;
        float z1 = 0.f, z2 = 0.f;
        void reset() noexcept { z1 = z2 = 0.f; }
        void setBypass() noexcept {
            b0 = 1.f;
            b1 = b2 = a1 = a2 = 0.f;
        }
        void setHighPass(float freqHz, float sr) noexcept;
        void setLowPass(float freqHz, float sr) noexcept;
        float tick(float x) noexcept {
            const float y = b0 * x + z1;
            z1 = b1 * x - a1 * y + z2;
            z2 = b2 * x - a2 * y;
            return y;
        }
    };

    std::shared_ptr<const MorphConvolver::Bank> bank;
    std::unique_ptr<MorphConvolver> convolver;
    int srcRate = 48000;
    int srcChannels = 0;
    int irLength = 0;

    std::array<float, 128> convL{}, convR{};
    std::array<Biquad, 2> hpf{}, lpf{};
    float smoothedMix = 1.f;
    float smoothedPhase = 1.f;
    float lastLowCut = -1.f;
    float lastHighCut = -1.f;
    bool initialized = false;
};

} // namespace pedal
