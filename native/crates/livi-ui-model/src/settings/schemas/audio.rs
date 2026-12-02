// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use crate::settings::node::{
    Choice, Condition, CustomPage, Label, Node, OnPick, OptionSource, OptionValue, Shown, choice,
    number_choice,
};

fn volume(key: &'static str, text: &'static str, icon: &'static str, path: &'static str) -> Node {
    Node::slider(Label::new(key, text), path)
        .icon(icon)
        .display_value()
        .shown(Shown::Percent)
        .page(Label::new(key, text))
}

fn text(key: &'static str, label: &'static str, value: &'static str) -> Choice {
    choice(Label::new(key, label), OptionValue::Text(value))
}

fn number(label: Label, path: &'static str, shown: Shown) -> Node {
    Node::number(label, path)
        .display_value()
        .shown(shown)
        .page(label)
}

fn pass(route: &'static str, label: Label, paths: [&'static str; 4]) -> Node {
    let [on, freq, shape, slope] = paths;
    Node::route(
        route,
        label,
        vec![
            Node::checkbox(Label::new("settings.eqOn", "On"), on),
            number(
                Label::new("settings.eqFreq", "Frequency"),
                freq,
                Shown::Suffix(" Hz"),
            )
            .range(Some(10.0), Some(24_000.0), Some(1.0)),
            Node::select(
                Label::new("settings.eqShape", "Characteristic"),
                shape,
                vec![
                    text("settings.eqButterworth", "Butterworth", "butterworth"),
                    text(
                        "settings.eqLinkwitzRiley",
                        "Linkwitz-Riley",
                        "linkwitzRiley",
                    ),
                    text("settings.eqBessel", "Bessel", "bessel"),
                ],
            )
            .display_value()
            .on_pick(OnPick::EvenSlope(slope))
            .page(Label::new("settings.eqShape", "Characteristic")),
            Node::select(Label::new("settings.eqSlope", "Slope"), slope, Vec::new())
                .display_value()
                .options_from(OptionSource::EqSlopes(shape))
                .page(Label::new("settings.eqSlope", "Slope")),
        ],
    )
    .display_value()
    .at_path(on)
}

const KIND: &str = "eqProfiles.{eq}.filters.{filter}.kind";

fn filter() -> Node {
    Node::route(
        "filter",
        Label::new("settings.eqFilter", "Filter"),
        vec![
            Node::custom(
                Label::new("settings.eqCurve", "Curve"),
                "eqCurve",
                CustomPage::EqFilterCurve,
            ),
            Node::checkbox(
                Label::new("settings.eqOn", "On"),
                "eqProfiles.{eq}.filters.{filter}.on",
            ),
            Node::select(
                Label::new("settings.eqType", "Type"),
                KIND,
                vec![
                    text("settings.eqBell", "Bell", "bell"),
                    text("settings.eqLowShelf", "Low Shelf", "lowShelf"),
                    text("settings.eqHighShelf", "High Shelf", "highShelf"),
                    text("settings.eqNotch", "Notch", "notch"),
                ],
            )
            .display_value()
            .page(Label::new("settings.eqType", "Type")),
            number(
                Label::new("settings.eqFreq", "Frequency"),
                "eqProfiles.{eq}.filters.{filter}.freq",
                Shown::Suffix(" Hz"),
            )
            .range(Some(10.0), Some(24_000.0), Some(1.0)),
            number(
                Label::new("settings.eqGain", "Gain"),
                "eqProfiles.{eq}.filters.{filter}.gainDb",
                Shown::Fixed(" dB"),
            )
            .range(Some(-24.0), Some(12.0), Some(0.1))
            .hidden(Condition::Matches(&[(KIND, &["notch"])])),
            Node::select(
                Label::new("settings.eqSlope", "Slope"),
                "eqProfiles.{eq}.filters.{filter}.slopeDb",
                vec![
                    number_choice("6 dB/oct", 6.0),
                    number_choice("12 dB/oct", 12.0),
                ],
            )
            .display_value()
            .page(Label::new("settings.eqSlope", "Slope"))
            .hidden(Condition::Matches(&[(KIND, &["bell", "notch"])])),
            Node::number(Label::plain("Q"), "eqProfiles.{eq}.filters.{filter}.q")
                .display_value()
                .shown(Shown::Fixed(""))
                .hidden(Condition::Matches(&[
                    (KIND, &["lowShelf", "highShelf"]),
                    ("eqProfiles.{eq}.filters.{filter}.slopeDb", &["6"]),
                ]))
                .range(Some(0.1), Some(20.0), Some(0.01))
                .page(Label::plain("Q")),
            Node::custom(
                Label::new("settings.eqDeleteFilter", "Delete Filter"),
                "eqFilterDelete",
                CustomPage::EqFilter,
            ),
        ],
    )
    .hidden(Condition::Never)
}

fn eq() -> Node {
    Node::route(
        "eq",
        Label::new("settings.eq", "EQ"),
        vec![
            Node::select(
                Label::new("settings.eqActiveProfile", "Active EQ"),
                "eqProfile",
                vec![text("settings.eqOff", "Off", "")],
            )
            .icon("eqActive")
            .display_value()
            .options_from(OptionSource::EqProfiles)
            .page(Label::new("settings.eqActiveProfile", "Active EQ")),
            Node::custom(
                Label::new("settings.eqProfiles", "Profiles"),
                "eqProfiles",
                CustomPage::EqProfiles,
            ),
            Node::route(
                "edit",
                Label::new("settings.eq", "EQ"),
                vec![
                    Node::custom(
                        Label::new("settings.eqCurve", "Curve"),
                        "eqCurve",
                        CustomPage::EqCurve,
                    ),
                    Node::text(Label::new("settings.name", "Name"), "eqEdit")
                        .display_value()
                        .length(Some(1), Some(32))
                        .page(Label::new("settings.name", "Name")),
                    Node::route(
                        "filters",
                        Label::new("settings.eqFilters", "Filters"),
                        vec![
                            Node::custom(
                                Label::new("settings.eqCurve", "Curve"),
                                "eqCurve",
                                CustomPage::EqFiltersCurve,
                            ),
                            Node::custom(
                                Label::new("settings.eqFilters", "Filters"),
                                "eqFilters",
                                CustomPage::EqFilters,
                            ),
                            filter(),
                        ],
                    )
                    .icon("eqFilters"),
                    pass(
                        "highPass",
                        Label::new("settings.eqHighPass", "High Pass"),
                        [
                            "eqProfiles.{eq}.highPass.on",
                            "eqProfiles.{eq}.highPass.freq",
                            "eqProfiles.{eq}.highPass.shape",
                            "eqProfiles.{eq}.highPass.slopeDb",
                        ],
                    )
                    .icon("eqHighPass"),
                    pass(
                        "lowPass",
                        Label::new("settings.eqLowPass", "Low Pass"),
                        [
                            "eqProfiles.{eq}.lowPass.on",
                            "eqProfiles.{eq}.lowPass.freq",
                            "eqProfiles.{eq}.lowPass.shape",
                            "eqProfiles.{eq}.lowPass.slopeDb",
                        ],
                    )
                    .icon("eqLowPass"),
                    number(
                        Label::new("settings.eqGain", "Gain"),
                        "eqProfiles.{eq}.gainDb",
                        Shown::Fixed(" dB"),
                    )
                    .range(Some(-24.0), Some(12.0), Some(0.1))
                    .icon("eqGain"),
                    number(
                        Label::new("settings.eqDelayLeft", "Delay Left"),
                        "eqProfiles.{eq}.delayLeftMs",
                        Shown::Fixed(" ms"),
                    )
                    .range(Some(0.0), Some(50.0), Some(0.01))
                    .icon("eqDelay"),
                    number(
                        Label::new("settings.eqDelayRight", "Delay Right"),
                        "eqProfiles.{eq}.delayRightMs",
                        Shown::Fixed(" ms"),
                    )
                    .range(Some(0.0), Some(50.0), Some(0.01))
                    .icon("eqDelay"),
                    Node::custom(
                        Label::new("settings.eqDelete", "Delete EQ"),
                        "eqDelete",
                        CustomPage::EqProfile,
                    ),
                ],
            )
            .hidden(Condition::Never),
        ],
    )
    .icon("equalizer")
}

fn system_default() -> crate::settings::node::Choice {
    choice(
        Label::new("settings.audioDeviceSystemDefault", "System default"),
        OptionValue::Text(""),
    )
}

pub fn schema() -> Node {
    Node::route(
        "audio",
        Label::new("settings.audio", "Audio"),
        vec![
            volume("settings.huVolume", "Head Unit", "huVolume", "huVolume"),
            volume("settings.music", "Music", "music", "audioVolume"),
            volume(
                "settings.navigation",
                "Navigation",
                "navigation",
                "navVolume",
            ),
            volume(
                "settings.voiceAssistant",
                "Voice Assistant",
                "voiceAssistant",
                "voiceAssistantVolume",
            ),
            volume(
                "settings.phoneCalls",
                "Phone Calls",
                "phoneCalls",
                "callVolume",
            ),
            volume(
                "settings.systemSounds",
                "System Sounds",
                "systemSounds",
                "systemSoundsVolume",
            ),
            Node::select(
                Label::new("settings.audioOutputDevice", "Audio Output"),
                "audioOutputDevice",
                vec![system_default()],
            )
            .icon("audioOutput")
            .label_path("audioOutputDeviceLabel")
            .display_value()
            .options_from(OptionSource::AudioSinks)
            .page(Label::new("settings.audioOutputDevice", "Audio Output")),
            Node::select(
                Label::new("settings.audioInputDevice", "Audio Input"),
                "audioInputDevice",
                vec![system_default()],
            )
            .icon("audioInput")
            .label_path("audioInputDeviceLabel")
            .display_value()
            .options_from(OptionSource::AudioSources)
            .page(Label::new("settings.audioInputDevice", "Audio Input")),
            Node::select(
                Label::new("settings.lineInDevice", "AUX In"),
                "lineInDevice",
                vec![choice(
                    Label::new("settings.lineInOff", "Off"),
                    OptionValue::Text(""),
                )],
            )
            .icon("audioInput")
            .label_path("lineInDeviceLabel")
            .display_value()
            .options_from(OptionSource::AudioSources)
            .page(Label::new("settings.lineInDevice", "AUX In")),
            Node::checkbox(Label::new("media.lineSource", "AUX"), "lineIn")
                .icon("audioInput")
                .hidden(Condition::Matches(&[("lineInDevice", &[""])])),
            Node::select(
                Label::new("settings.samplingFrequency", "Sampling Frequency"),
                "samplingFrequency",
                vec![number_choice("44.1 kHz", 0.0), number_choice("48 kHz", 1.0)],
            )
            .icon("samplingFrequency")
            .display_value()
            .page(Label::new(
                "settings.samplingFrequency",
                "Sampling Frequency",
            )),
            eq(),
            Node::checkbox(
                Label::new(
                    "settings.huVolumeLinkSystem",
                    "Link Head Unit to System Volume",
                ),
                "huVolumeLinkSystem",
            )
            .icon("volumeLink"),
            Node::checkbox(
                Label::new("settings.disableAudio", "Disable Audio"),
                "disableAudioOutput",
            )
            .icon("audioOff"),
            Node::route(
                "info",
                Label::new("settings.audioInfo", "Info"),
                vec![Node::custom(
                    Label::new("settings.audioInfo", "Info"),
                    "carName",
                    CustomPage::AudioInfo,
                )],
            )
            .icon("audioInfo"),
        ],
    )
    .icon("audio")
}
