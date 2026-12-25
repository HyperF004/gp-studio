// Adapted for GP Studio from WTdusk/WT-Duskboard (AGPL-3.0), 2026-12-20.
#include "UserIRLoader.h"
#include <algorithm>
#include <cmath>
#include <cstring>
#include <fstream>
#include <numbers>
#include <stdexcept>
#include <vector>

namespace pedal {
namespace {

constexpr int kMaxIrSeconds = 2;

uint32_t readU32(const unsigned char *p) {
    return uint32_t(p[0]) | (uint32_t(p[1]) << 8) | (uint32_t(p[2]) << 16) | (uint32_t(p[3]) << 24);
}
uint16_t readU16(const unsigned char *p) {
    return uint16_t(p[0]) | (uint16_t(p[1]) << 8);
}

struct DecodedWav {
    int sampleRate = 48000;
    int channels = 1;
    std::vector<std::vector<float>> audio;
};

DecodedWav decodeWavFile(const std::filesystem::path &file) {
    std::ifstream stream(file, std::ios::binary);
    if (!stream)
        throw std::runtime_error("Cannot open IR WAV file");

    std::array<unsigned char, 12> header{};
    stream.read(reinterpret_cast<char *>(header.data()), header.size());
    if (!stream || std::memcmp(header.data(), "RIFF", 4) != 0 || std::memcmp(header.data() + 8, "WAVE", 4) != 0)
        throw std::runtime_error("Invalid WAV header");

    bool hasFmt = false;
    int audioFormat = 0;
    int numChannels = 0;
    int sampleRate = 0;
    int bitsPerSample = 0;
    int blockAlign = 0;
    std::vector<unsigned char> dataBytes;

    while (stream) {
        std::array<unsigned char, 8> chunk{};
        stream.read(reinterpret_cast<char *>(chunk.data()), 8);
        if (!stream)
            break;
        const uint32_t size = readU32(chunk.data() + 4);
        if (size > 128u * 1024u * 1024u)
            throw std::runtime_error("WAV file is too large for an impulse response");

        if (std::memcmp(chunk.data(), "fmt ", 4) == 0) {
            if (size < 16)
                throw std::runtime_error("Invalid WAV fmt chunk");
            std::vector<unsigned char> fmt(size);
            stream.read(reinterpret_cast<char *>(fmt.data()), size);
            if (!stream)
                throw std::runtime_error("Truncated WAV fmt chunk");
            audioFormat = readU16(fmt.data());
            numChannels = readU16(fmt.data() + 2);
            sampleRate = static_cast<int>(readU32(fmt.data() + 4));
            blockAlign = readU16(fmt.data() + 12);
            bitsPerSample = readU16(fmt.data() + 14);
            if (audioFormat == 0xFFFE && size >= 40) {
                audioFormat = readU16(fmt.data() + 24);
            }
            hasFmt = true;
        } else if (std::memcmp(chunk.data(), "data", 4) == 0) {
            dataBytes.resize(size);
            stream.read(reinterpret_cast<char *>(dataBytes.data()), size);
            if (!stream)
                throw std::runtime_error("Truncated WAV data chunk");
        } else {
            stream.seekg(size, std::ios::cur);
        }
        if (size & 1u)
            stream.seekg(1, std::ios::cur);
    }

    if (!hasFmt || dataBytes.empty())
        throw std::runtime_error("WAV file missing format or audio data");
    if (numChannels < 1 || numChannels == 3 || numChannels > 4)
        throw std::runtime_error("IR WAV must have 1, 2, or 4 channels");
    if (sampleRate < 8000 || sampleRate > 384000)
        throw std::runtime_error("Unsupported IR WAV sample rate");
    if (audioFormat != 1 && audioFormat != 3)
        throw std::runtime_error("Unsupported WAV encoding (PCM or IEEE Float required)");
    if (audioFormat == 1 && bitsPerSample != 8 && bitsPerSample != 16 && bitsPerSample != 24 && bitsPerSample != 32)
        throw std::runtime_error("Unsupported PCM bit depth");
    if (audioFormat == 3 && bitsPerSample != 32 && bitsPerSample != 64)
        throw std::runtime_error("Unsupported IEEE Float bit depth");

    const int bytesPerSample = bitsPerSample / 8;
    const int expectedBlockAlign = numChannels * bytesPerSample;
    if (blockAlign < expectedBlockAlign)
        blockAlign = expectedBlockAlign;
    const size_t totalFrames = dataBytes.size() / static_cast<size_t>(blockAlign);
    if (totalFrames < 1)
        throw std::runtime_error("IR WAV contains no audio frames");

    // Cap decoded frames to avoid excessive memory before resampling.
    const size_t maxSrcFrames = static_cast<size_t>(std::ceil(double(kMaxIrSeconds + 1) * double(sampleRate)));
    const size_t frames = std::min(totalFrames, maxSrcFrames);

    DecodedWav out;
    out.sampleRate = sampleRate;
    out.channels = numChannels;
    out.audio.resize(static_cast<size_t>(numChannels), std::vector<float>(frames, 0.f));

    for (size_t f = 0; f < frames; ++f) {
        const unsigned char *framePtr = dataBytes.data() + f * static_cast<size_t>(blockAlign);
        for (int c = 0; c < numChannels; ++c) {
            const unsigned char *p = framePtr + c * bytesPerSample;
            float sample = 0.f;
            if (audioFormat == 1) {
                if (bitsPerSample == 8) {
                    sample = (static_cast<int>(p[0]) - 128) / 128.f;
                } else if (bitsPerSample == 16) {
                    const int16_t v = static_cast<int16_t>(readU16(p));
                    sample = static_cast<float>(v) / 32768.f;
                } else if (bitsPerSample == 24) {
                    int32_t v = static_cast<int32_t>(p[0]) | (static_cast<int32_t>(p[1]) << 8) |
                                (static_cast<int32_t>(p[2]) << 16);
                    if (v & 0x800000)
                        v |= ~0xFFFFFF;
                    sample = static_cast<float>(v) / 8388608.f;
                } else {
                    const int32_t v = static_cast<int32_t>(readU32(p));
                    sample = static_cast<float>(static_cast<double>(v) / 2147483648.0);
                }
            } else {
                if (bitsPerSample == 32) {
                    uint32_t bits = readU32(p);
                    std::memcpy(&sample, &bits, 4);
                } else {
                    uint64_t lo = readU32(p);
                    uint64_t hi = readU32(p + 4);
                    uint64_t bits = lo | (hi << 32);
                    double d = 0.0;
                    std::memcpy(&d, &bits, 8);
                    sample = static_cast<float>(d);
                }
            }
            out.audio[static_cast<size_t>(c)][f] = std::isfinite(sample) ? sample : 0.f;
        }
    }
    return out;
}

std::vector<float> resample(const std::vector<float> &in, int srcRate, int rate) {
    if (srcRate == rate || in.empty())
        return in;
    const double ratio = double(rate) / static_cast<double>(srcRate);
    const size_t outLen = std::max<size_t>(1, static_cast<size_t>(std::llround(double(in.size()) * ratio)));
    std::vector<float> out(outLen, 0.f);

    constexpr int halfTaps = 16;
    const double cutoff = std::min(1.0, ratio);
    const double pi = std::numbers::pi_v<double>;
    // Scale amplitude by cutoff when downsampling to preserve impulse area (unity DC gain).
    const double gainScale = (ratio < 1.0) ? ratio : 1.0;

    for (size_t i = 0; i < outLen; ++i) {
        const double srcPos = static_cast<double>(i) / ratio;
        const int center = static_cast<int>(std::floor(srcPos));
        double acc = 0.0;
        for (int k = -halfTaps + 1; k <= halfTaps; ++k) {
            const int idx = center + k;
            if (idx < 0 || idx >= static_cast<int>(in.size()))
                continue;
            const double x = srcPos - static_cast<double>(idx);
            const double sincArg = pi * cutoff * x;
            const double sinc = (std::abs(sincArg) < 1e-12) ? 1.0 : (std::sin(sincArg) / sincArg);
            const double u = (x + halfTaps) / (2.0 * halfTaps);
            if (u < 0.0 || u > 1.0)
                continue;
            // Blackman window
            const double win = 0.42 - 0.5 * std::cos(2.0 * pi * u) + 0.08 * std::cos(4.0 * pi * u);
            acc += static_cast<double>(in[static_cast<size_t>(idx)]) * sinc * win;
        }
        out[i] = static_cast<float>(acc * gainScale);
    }
    return out;
}

} // namespace

void UserIRLoader::Biquad::setHighPass(float freqHz, float sr) noexcept {
    const float w0 = 2.f * std::numbers::pi_v<float> * std::clamp(freqHz, 10.f, sr * 0.45f) / sr;
    const float c = std::cos(w0);
    const float s = std::sin(w0);
    const float alpha = s / std::sqrt(2.f); // Butterworth Q = 0.7071
    const float a0 = 1.f + alpha;
    b0 = ((1.f + c) * 0.5f) / a0;
    b1 = -(1.f + c) / a0;
    b2 = ((1.f + c) * 0.5f) / a0;
    a1 = (-2.f * c) / a0;
    a2 = (1.f - alpha) / a0;
}

void UserIRLoader::Biquad::setLowPass(float freqHz, float sr) noexcept {
    const float w0 = 2.f * std::numbers::pi_v<float> * std::clamp(freqHz, 10.f, sr * 0.45f) / sr;
    const float c = std::cos(w0);
    const float s = std::sin(w0);
    const float alpha = s / std::sqrt(2.f);
    const float a0 = 1.f + alpha;
    b0 = ((1.f - c) * 0.5f) / a0;
    b1 = (1.f - c) / a0;
    b2 = ((1.f - c) * 0.5f) / a0;
    a1 = (-2.f * c) / a0;
    a2 = (1.f - alpha) / a0;
}


UserIRLoader::~UserIRLoader() = default;

void UserIRLoader::clear() {
    convolver.reset();
    bank.reset();
    srcRate = 48000;
    srcChannels = 0;
    irLength = 0;
    for (auto &f : hpf)
        f.reset();
    for (auto &f : lpf)
        f.reset();
    initialized = false;
}

void UserIRLoader::load(const std::filesystem::path &wavFile) {
    if (wavFile.empty()) {
        clear();
        return;
    }
    auto decoded = decodeWavFile(wavFile);
    prepare(std::move(decoded.audio), decoded.sampleRate);
}

void UserIRLoader::reset() noexcept {
    if (convolver) convolver->reset();
    for (auto &f : hpf) f.reset();
    for (auto &f : lpf) f.reset();
    initialized = false;
}

// Synthesized cabinet responses: cone resonance, mid scoop, presence and rolloff.
void UserIRLoader::loadPreset(int model) {
    const bool open = model == 1, stack = model == 2;
    std::vector<float> ir(deviceRate / 25);
    ir[0] = 1;
    Biquad filter;
    auto apply = [&] {
        filter.reset();
        for (float &v : ir) v = filter.tick(v);
    };
    auto peak = [&](float hz, float q, float db) {
        const float a = std::pow(10.f, db / 40.f);
        const float w = 2 * std::numbers::pi_v<float> * hz / deviceRate;
        const float alpha = std::sin(w) / (2*q);
        const float d = 1 + alpha/a;
        filter.b0 = (1 + alpha*a)/d;
        filter.b1 = filter.a1 = -2*std::cos(w)/d;
        filter.b2 = (1 - alpha*a)/d;
        filter.a2 = (1 - alpha/a)/d;
        apply();
    };
    filter.setHighPass(open ? 105 : 70, deviceRate);
    apply();
    // Keep each cabinet's character, but avoid the old double low-pass at
    // 4.4–6.1 kHz that removed too much bite and air (8–10 kHz fell by
    // 20–35 dB). These voicings stay warm while retaining string attack.
    peak(stack ? 108 : 145, 1.8, stack ? 3.2 : 1);
    peak(open ? 430 : 310, 0.85, stack ? -2.7 : -3.2);
    peak(stack ? 1650 : 2300, 1.1, stack ? 2.2 : open ? 2.2 : 2.8);
    peak(3600, 2.8, stack ? -1 : open ? 0 : -0.5);
    filter.setLowPass(open ? 9200 : stack ? 7200 : 8400, deviceRate);
    apply();
    apply();
    prepare({ir}, deviceRate);
}

void UserIRLoader::prepare(std::vector<std::vector<float>> audio, int sampleRate) {
    const auto channels = audio.size();
    const auto kMaxIrSamples = deviceRate * kMaxIrSeconds;
    std::vector<std::vector<float>> resampled(channels);
    size_t maxLen = 0;
    for (size_t c = 0; c < channels; ++c) {
        resampled[c] = resample(audio[c], sampleRate, deviceRate);
        if (resampled[c].size() > static_cast<size_t>(kMaxIrSamples)) {
            resampled[c].resize(static_cast<size_t>(kMaxIrSamples));
            // Smooth 64-sample fade out if truncated
            const size_t fade = std::min<size_t>(64, resampled[c].size());
            for (size_t i = 0; i < fade; ++i)
                resampled[c][resampled[c].size() - fade + i] *= float(fade - 1 - i) / float(fade);
        }
        maxLen = std::max(maxLen, resampled[c].size());
    }
    if (maxLen < 1)
        throw std::runtime_error("Decoded IR has zero length");

    // Trim trailing near-silence to save CPU while preserving full audible tail
    size_t trimmedLen = maxLen;
    while (trimmedLen > 32) {
        float peak = 0.f;
        for (const auto &ch : resampled)
            if (trimmedLen - 1 < ch.size())
                peak = std::max(peak, std::abs(ch[trimmedLen - 1]));
        if (peak > 1e-6f)
            break;
        --trimmedLen;
    }
    maxLen = std::max<size_t>(32, trimmedLen);
    for (auto &ch : resampled)
        ch.resize(maxLen, 0.f);

    MorphConvolver::Impulse impulse;
    for (auto &ch : impulse)
        ch.assign(maxLen, 0.f);

    if (channels == 1) {
        impulse[0] = resampled[0]; // LL
        impulse[3] = resampled[0]; // RR
    } else if (channels == 2) {
        impulse[0] = resampled[0]; // LL
        impulse[3] = resampled[1]; // RR
    } else {
        // 4-channel true stereo matrix: LL, RL, LR, RR
        impulse[0] = resampled[0];
        impulse[1] = resampled[1];
        impulse[2] = resampled[2];
        impulse[3] = resampled[3];
    }

    auto newBank = std::make_shared<MorphConvolver::Bank>(static_cast<int>(maxLen));
    newBank->add(impulse);
    auto newConv = std::make_unique<MorphConvolver>(*newBank);
    MorphConvolver::Selection sel;
    sel.add(0, 1.f);
    newConv->setSelection(sel, true);

    bank = std::move(newBank);
    convolver = std::move(newConv);
    srcRate = sampleRate;
    srcChannels = channels;
    irLength = static_cast<int>(maxLen);
    for (auto &f : hpf)
        f.reset();
    for (auto &f : lpf)
        f.reset();
    initialized = false;
}

double UserIRLoader::tailSeconds() const {
    return convolver ? static_cast<double>(irLength) / deviceRate : 0.0;
}

void UserIRLoader::process(const float *inL, const float *inR, float *outL, float *outR, int count,
                           const Controls &controls) noexcept {
    if (count < 1 || count > 128)
        return;

    const float lc = std::isfinite(controls.lowCutNorm) ? std::clamp(controls.lowCutNorm, 0.f, 1.f) : 0.f;
    const float hc = std::isfinite(controls.highCutNorm) ? std::clamp(controls.highCutNorm, 0.f, 1.f) : 1.f;
    const float targetMix = std::isfinite(controls.mix) ? std::clamp(controls.mix, 0.f, 1.f) : 1.f;
    const float targetPhase = controls.phaseInvert ? -1.f : 1.f;

    if (!initialized) {
        smoothedMix = targetMix;
        smoothedPhase = targetPhase;
        initialized = true;
    }

    if (std::abs(lc - lastLowCut) > 1e-4f) {
        lastLowCut = lc;
        if (lc <= 0.005f) {
            hpf[0].setBypass();
            hpf[1].setBypass();
        } else {
            const float freq = 20.f * std::pow(25.f, lc); // 20 Hz .. 500 Hz
            hpf[0].setHighPass(freq, deviceRate);
            hpf[1].setHighPass(freq, deviceRate);
        }
    }
    if (std::abs(hc - lastHighCut) > 1e-4f) {
        lastHighCut = hc;
        if (hc >= 0.995f) {
            lpf[0].setBypass();
            lpf[1].setBypass();
        } else {
            const float freq = 1500.f * std::pow(20000.f / 1500.f, hc); // 1.5 kHz .. 20 kHz
            lpf[0].setLowPass(freq, deviceRate);
            lpf[1].setLowPass(freq, deviceRate);
        }
    }

    if (convolver) {
        convolver->process(inL, inR, convL.data(), convR.data(), count);
    } else {
        std::copy_n(inL, count, convL.data());
        std::copy_n(inR, count, convR.data());
    }

    constexpr float mixStep = 1.f / 480.f;
    constexpr float phaseStep = 2.f / 480.f;
    for (int i = 0; i < count; ++i) {
        smoothedMix += std::clamp(targetMix - smoothedMix, -mixStep, mixStep);
        smoothedPhase += std::clamp(targetPhase - smoothedPhase, -phaseStep, phaseStep);

        const float dl = std::isfinite(inL[i]) ? inL[i] : 0.f;
        const float dr = std::isfinite(inR[i]) ? inR[i] : 0.f;
        float wl = lpf[0].tick(hpf[0].tick(convL[i])) * smoothedPhase;
        float wr = lpf[1].tick(hpf[1].tick(convR[i])) * smoothedPhase;
        const float yl = dl + smoothedMix * (wl - dl);
        const float yr = dr + smoothedMix * (wr - dr);
        outL[i] = std::isfinite(yl) ? yl : 0.f;
        outR[i] = std::isfinite(yr) ? yr : 0.f;
    }
}

} // namespace pedal

extern "C" {
pedal::UserIRLoader *cab_create(int rate, int preset, const char *path) noexcept {
    try {
        auto ir = std::make_unique<pedal::UserIRLoader>(rate);
        if (path) ir->load(std::filesystem::u8path(path));
        else ir->loadPreset(preset);
        return ir->isLoaded() ? ir.release() : nullptr;
    } catch (...) { return nullptr; }
}
void cab_free(pedal::UserIRLoader *ir) noexcept { delete ir; }
void cab_reset(pedal::UserIRLoader *ir) noexcept { ir->reset(); }
double cab_tail(pedal::UserIRLoader *ir) noexcept { return ir->tailSeconds(); }
void cab_process(pedal::UserIRLoader *ir, float *l, float *r, int n,
                 float low, float high, float mix, int invert) noexcept {
    pedal::UserIRLoader::Controls controls{
        std::log(low/20.f)/std::log(25.f),
        std::log(high/1500.f)/std::log(20000.f/1500.f), mix, invert != 0};
    for (int i=0; i<n; i+=128)
        ir->process(l+i,r+i,l+i,r+i,std::min(128,n-i),controls);
}
}
