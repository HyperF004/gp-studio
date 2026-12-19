#pragma once

#include <juce_audio_basics/juce_audio_basics.h>
#include "FacetEngine.h"

class FacetMpe
{
public:
    enum class MessageResult { passThrough, consumed, notesCleared };

    void reset(int memberRange)
    {
        rpn.reset();
        members = 15;
        configuredRange = memberRange;
        masterRange = 2;
        noteRange = memberRange;
        resetControllers();
    }

    void setMemberRange(FacetEngine& guitar, int range)
    {
        if (range == configuredRange) return;
        configuredRange = range;
        noteRange = range;
        updateMembers(guitar);
    }

    void panic(FacetEngine& guitar)
    {
        guitar.silenceMpeNotes(0);
        resetControllers();
        guitar.setMpeZoneExpression({});
    }

    bool isMember(int channel) const noexcept { return channel >= 2 && channel <= members + 1; }

    int noteOn(FacetEngine& guitar, const juce::MidiMessage& msg, int string = -1) const
    {
        const int channel = msg.getChannel();
        return guitar.mpeNoteOn(channel, msg.getNoteNumber(), msg.getFloatVelocity(), expressionFor(channel), string);
    }

    void noteOff(FacetEngine& guitar, const juce::MidiMessage& msg) const
    {
        const int channel = msg.getChannel();
        guitar.mpeNoteOff(channel, msg.getNoteNumber(), sustain);
    }

    // Manager-channel performance CCs can still reach Facet's global mappings.
    MessageResult handleExpression(FacetEngine& guitar, const juce::MidiMessage& msg)
    {
        const int channel = msg.getChannel();
        if (channel != 1 && !isMember(channel)) return MessageResult::consumed;
        auto& state = channels[channel - 1];
        if (msg.isPitchWheel())
        {
            const int value = msg.getPitchWheelValue() - 8192;
            state.wheel = value / (value < 0 ? 8192. : 8191.);
            updateExpression(guitar, channel);
            return MessageResult::consumed;
        }
        if (msg.isChannelPressure())
        {
            state.expression.pressure = msg.getChannelPressureValue() / 127.f;
            updateExpression(guitar, channel);
            return MessageResult::consumed;
        }
        if (!msg.isController()) return MessageResult::passThrough;

        const int cc = msg.getControllerNumber();
        const int value = msg.getControllerValue();
        switch (cc)
        {
            case 74:
                state.expression.timbre = (value - 64) / (value < 64 ? 64.f : 63.f);
                updateExpression(guitar, channel);
                return MessageResult::consumed;
            case 64:
                if (channel == 1)
                {
                    sustain = value >= 64;
                    if (!sustain) guitar.releaseMpePedal();
                }
                return MessageResult::consumed;
            case 120:
                guitar.silenceMpeNotes(channel == 1 ? 0 : channel);
                return MessageResult::notesCleared;
            case 123:
                guitar.mpeNoteOff(channel == 1 ? 0 : channel, -1, sustain);
                return MessageResult::notesCleared;
            case 121:
                if (channel == 1)
                {
                    guitar.releaseMpePedal();
                    resetControllers();
                    guitar.setMpeZoneExpression({});
                    updateMembers(guitar);
                }
                else
                {
                    state = {};
                    updateExpression(guitar, channel);
                }
                return MessageResult::consumed;
            case 6:
            case 38:
            case 98:
            case 99:
            case 100:
            case 101:
                if (const auto event = rpn.tryParse(channel, cc, value); event && !event->isNRPN)
                {
                    const int whole = event->is14BitValue ? event->value >> 7 : event->value;
                    if (event->parameterNumber == 6 && channel == 1 && !event->is14BitValue && whole <= 15)
                    {
                        panic(guitar);
                        members = whole;
                        masterRange = 2;
                        noteRange = 48;
                        return MessageResult::notesCleared;
                    }
                    else if (event->parameterNumber == 0)
                    {
                        const double cents = event->is14BitValue ? std::min(99, event->value & 127) / 100. : 0.;
                        const double range = std::min(96., whole + cents);
                        if (channel == 1)
                        {
                            masterRange = range;
                            updateExpression(guitar, channel);
                        }
                        else
                        {
                            noteRange = range;
                            updateMembers(guitar);
                        }
                    }
                }
                return MessageResult::consumed;
            default:
                return isMember(channel) ? MessageResult::consumed : MessageResult::passThrough;
        }
    }

private:
    struct Channel
    {
        double wheel = 0;
        FacetEngine::Expression expression;
    };

    void resetControllers() noexcept { channels = {}; sustain = false; }

    FacetEngine::Expression expressionFor(int channel) const noexcept
    {
        const auto& state = channels[channel - 1];
        auto expression = state.expression;
        expression.bend = std::exp2(state.wheel * (channel == 1 ? masterRange : noteRange) / 12.);
        return expression;
    }

    void updateExpression(FacetEngine& guitar, int channel) const
    {
        const auto expression = expressionFor(channel);
        if (channel == 1) guitar.setMpeZoneExpression(expression);
        else guitar.updateMpeExpression(channel, expression);
    }

    void updateMembers(FacetEngine& guitar) const
    {
        for (int ch = 2; ch <= members + 1; ++ch)
            updateExpression(guitar, ch);
    }

    juce::MidiRPNDetector rpn;
    std::array<Channel, 16> channels{};
    double masterRange = 2, noteRange = 48;
    int members = 15, configuredRange = 48;
    bool sustain = false;
};
