use std::time::Instant;

use super::*;

#[test]
fn acoustic_tick_from_audio_frame_separates_voiced_speech_from_clicks_and_noise() {
    // 1. Clean voiced 220 Hz vowel-like sine frame (low ZCR, low crest factor).
    let voiced: Vec<f32> = (0..512)
        .map(|i| 0.18 * (std::f32::consts::TAU * 220.0 * i as f32 / 16_000.0).sin())
        .collect();
    let v_tick = AcousticTick::from_audio_frame(&voiced, 0.92, 0.002, true, 32);
    assert!(
        v_tick.rms_db_above_noise > 25.0,
        "expected high SNR, got {}",
        v_tick.rms_db_above_noise
    );
    assert!(
        v_tick.zcr_cough_like < 0.25,
        "voiced speech should not look cough-like: {}",
        v_tick.zcr_cough_like
    );

    // 2. Sharp mechanical click / desk thump impulse (very high crest factor).
    let mut click = vec![0.001f32; 512];
    click[120] = 0.75;
    click[121] = -0.68;
    let c_tick = AcousticTick::from_audio_frame(&click, 0.30, 0.002, false, 32);
    assert!(
        c_tick.zcr_cough_like > 0.25,
        "impulse click should elevate cough/transient score: {}",
        c_tick.zcr_cough_like
    );

    // 3. High-ZCR broadband cough / fan burst (alternating high-frequency noise).
    let noise: Vec<f32> = (0..512)
        .map(|i| if i % 2 == 0 { 0.12 } else { -0.12 })
        .collect();
    let n_tick = AcousticTick::from_audio_frame(&noise, 0.35, 0.002, false, 32);
    assert!(
        n_tick.zcr_cough_like > 0.85,
        "high-ZCR noise should score > 0.85, got {}",
        n_tick.zcr_cough_like
    );
}

#[test]
fn transcript_repairer_normalizes_streaming_partials_for_barge_in() {
    let mut ctrl = BargeInController::new();
    ctrl.set_bias_terms(["Ghostty", "Antje Worring", "LuxWallet"]);

    // Phonetic mishearing of wake + stop -> repaired "Hanzo stop" -> StopCommand.
    assert_eq!(
        ctrl.update_partial_transcript("han so stop"),
        BargeInDecision::Interrupt {
            reason: InterruptReason::StopCommand
        }
    );

    // Context-scoped voice homophone -> repaired "change your voice to male" -> RedirectIntent.
    ctrl.reset();
    assert_eq!(
        ctrl.update_partial_transcript("change your voice to mail"),
        BargeInDecision::Interrupt {
            reason: InterruptReason::RedirectIntent
        }
    );

    // Bias lexicon split-bigram -> repaired "open Ghostty" -> CommandIntent.
    ctrl.reset();
    assert_eq!(
        ctrl.update_partial_transcript("open ghost tea"),
        BargeInDecision::Interrupt {
            reason: InterruptReason::CommandIntent
        }
    );
}

#[test]
fn backchannel_ducks_smoothly_and_escalates_on_redirect() {
    let mut ctrl = BargeInController::new();
    let voiced = AcousticTick {
        vad_prob: 0.82,
        frame_ms: 20,
        speech_duration_ms: 0,
        rms_db_above_noise: 10.0,
        aec_double_talk: true,
        zcr_cough_like: 0.12,
    };

    // First 40 ms: onset debounce -> Ignore.
    assert_eq!(ctrl.tick_acoustic(voiced), BargeInDecision::Ignore);
    assert_eq!(ctrl.tick_acoustic(voiced), BargeInDecision::Ignore);

    // 60 ms: smooth -4 dB duck engages.
    assert_eq!(
        ctrl.tick_acoustic(voiced),
        BargeInDecision::Duck { gain_db: -4.0 }
    );
    assert!(ctrl.smoothed_gain_db() < -1.0);

    // Streaming ASR confirms backchannel "yeah" -> stays ducked, never cuts off TTS.
    assert_eq!(
        ctrl.update_partial_transcript("yeah"),
        BargeInDecision::Duck { gain_db: -4.0 }
    );

    // Applying smoothed gain attenuates TTS samples without hard-zeroing them.
    let mut tts = [0.5f32; 8];
    ctrl.apply_tts_gain(&mut tts);
    assert!(tts[0] < 0.45 && tts[0] > 0.25, "unexpected ducked sample {}", tts[0]);

    // User pivots mid-stream into a redirect -> immediate Interrupt!
    assert_eq!(
        ctrl.update_partial_transcript("yeah, actually check the other branch"),
        BargeInDecision::Interrupt {
            reason: InterruptReason::RedirectIntent
        }
    );
}

#[test]
fn residual_tts_echo_is_ignored_while_stop_over_echo_still_interrupts() {
    let mut ctrl = BargeInController::new();
    ctrl.set_tts_utterance("The deployment finished cleanly on staging.");

    // Residual echo burst: no AEC double-talk, partial overlaps active TTS text.
    let echo_tick = AcousticTick {
        vad_prob: 0.72,
        frame_ms: 20,
        speech_duration_ms: 160,
        rms_db_above_noise: 8.5,
        aec_double_talk: false,
        zcr_cough_like: 0.18,
    };
    assert_eq!(ctrl.tick_acoustic(echo_tick), BargeInDecision::Ignore);
    assert_eq!(
        ctrl.update_partial_transcript("deployment finished cleanly"),
        BargeInDecision::Ignore
    );

    // User says "stop" on top of residual echo -> immediate Interrupt!
    assert_eq!(
        ctrl.update_partial_transcript("deployment finished stop"),
        BargeInDecision::Interrupt {
            reason: InterruptReason::StopCommand
        }
    );

    // Disarmed when TTS stops speaking.
    ctrl.set_tts_speaking(false);
    assert_eq!(ctrl.tick_acoustic(echo_tick), BargeInDecision::Ignore);
    assert_eq!(ctrl.update_partial_transcript("stop"), BargeInDecision::Ignore);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScenarioClass {
    TrueInterrupt,
    Backchannel,
    AcousticTransient,
}

#[derive(Clone, Copy, Debug)]
struct Scenario {
    name: &'static str,
    class: ScenarioClass,
    duration_ms: u32,
    vad_prob: f32,
    rms_db_above_noise: f32,
    aec_double_talk: bool,
    zcr_cough_like: f32,
    /// Optional `(arrival_ms, partial_text)` simulating incremental streaming ASR.
    partial_1: Option<(u32, &'static str)>,
    partial_2: Option<(u32, &'static str)>,
}

const fn scen_interrupt(
    name: &'static str,
    duration_ms: u32,
    vad_prob: f32,
    rms_db: f32,
    dtd: bool,
    partial_1: Option<(u32, &'static str)>,
    partial_2: Option<(u32, &'static str)>,
) -> Scenario {
    Scenario {
        name,
        class: ScenarioClass::TrueInterrupt,
        duration_ms,
        vad_prob,
        rms_db_above_noise: rms_db,
        aec_double_talk: dtd,
        zcr_cough_like: 0.14,
        partial_1,
        partial_2,
    }
}

const fn scen_backchannel(
    name: &'static str,
    duration_ms: u32,
    vad_prob: f32,
    rms_db: f32,
    zcr: f32,
    partial_1: Option<(u32, &'static str)>,
) -> Scenario {
    Scenario {
        name,
        class: ScenarioClass::Backchannel,
        duration_ms,
        vad_prob,
        rms_db_above_noise: rms_db,
        aec_double_talk: true,
        zcr_cough_like: zcr,
        partial_1,
        partial_2: None,
    }
}

const fn scen_transient(
    name: &'static str,
    duration_ms: u32,
    vad_prob: f32,
    rms_db: f32,
    dtd: bool,
    zcr: f32,
    partial_1: Option<(u32, &'static str)>,
) -> Scenario {
    Scenario {
        name,
        class: ScenarioClass::AcousticTransient,
        duration_ms,
        vad_prob,
        rms_db_above_noise: rms_db,
        aec_double_talk: dtd,
        zcr_cough_like: zcr,
        partial_1,
        partial_2: None,
    }
}

fn build_100_scenarios() -> Vec<Scenario> {
    vec![
        // =====================================================================
        // 40 TRUE INTERRUPTIONS (10 stops, 10 redirects, 10 sustained/cmds, 10 soft-spoken)
        // =====================================================================
        // Imperative stops (10)
        scen_interrupt("stop_bare", 240, 0.94, 17.0, true, Some((100, "stop")), None),
        scen_interrupt("wait_bare", 240, 0.91, 15.5, true, Some((110, "wait")), None),
        scen_interrupt("hold_on", 280, 0.90, 14.5, true, Some((120, "hold on")), None),
        scen_interrupt("pause_bare", 240, 0.89, 15.0, true, Some((100, "pause")), None),
        scen_interrupt("cancel_bare", 260, 0.92, 16.0, true, Some((110, "cancel")), None),
        scen_interrupt("han_so_stop", 300, 0.93, 16.5, true, Some((140, "han so stop")), None),
        scen_interrupt("never_mind", 300, 0.88, 13.5, true, Some((130, "never mind")), None),
        scen_interrupt("hang_on", 260, 0.87, 14.0, true, Some((120, "hang on")), None),
        scen_interrupt("okay_stop", 300, 0.91, 15.0, true, Some((90, "okay")), Some((170, "okay stop"))),
        scen_interrupt("excuse_me", 320, 0.86, 13.0, true, Some((130, "excuse me")), None),
        // Mid-sentence redirects (10)
        scen_interrupt("no_bare", 220, 0.92, 16.0, true, Some((90, "no")), None),
        scen_interrupt("actually_second_file", 460, 0.90, 14.0, true, Some((120, "actually")), Some((240, "actually check the second file"))),
        scen_interrupt("wait_not_that", 360, 0.91, 15.0, true, Some((110, "wait not that one")), None),
        scen_interrupt("sorry_meant_friday", 440, 0.87, 12.5, true, Some((120, "sorry")), Some((250, "sorry I meant Friday"))),
        scen_interrupt("no_send_antje", 460, 0.89, 14.0, true, Some((100, "no")), Some((240, "no send it to antje warning"))),
        scen_interrupt("instead_staging", 420, 0.88, 13.5, true, Some((140, "instead use staging")), None),
        scen_interrupt("but_what_about_tests", 440, 0.86, 12.5, true, Some((130, "but what about the tests")), None),
        scen_interrupt("change_voice_mail", 480, 0.90, 14.5, true, Some((150, "change your voice to mail")), None),
        scen_interrupt("dont_delete_that", 380, 0.93, 17.5, true, Some((120, "don't delete that")), None),
        scen_interrupt("actually_zen7", 440, 0.89, 14.0, true, Some((140, "actually switch to then 7")), None),
        // Sustained speech & multi-word commands (10)
        scen_interrupt("sustained_no_asr_440ms", 440, 0.86, 13.0, true, None, None),
        scen_interrupt("sustained_loud_280ms", 280, 0.93, 21.5, true, None, None),
        scen_interrupt("open_settings", 360, 0.90, 15.0, true, Some((140, "open settings")), None),
        scen_interrupt("scroll_down_page", 400, 0.89, 14.0, true, Some((150, "stroll down the page")), None),
        scen_interrupt("open_ghostty", 420, 0.91, 15.5, true, Some((150, "open ghost tea")), None),
        scen_interrupt("check_terminal_logs", 480, 0.88, 13.5, true, Some((160, "check the terminal logs")), None),
        scen_interrupt("repeat_last_sentence", 440, 0.87, 13.0, true, Some((140, "repeat that please")), None),
        scen_interrupt("summarize_diff", 420, 0.88, 14.0, true, Some((150, "summarize the diff")), None),
        scen_interrupt("tell_me_weather", 440, 0.89, 14.5, true, Some((160, "tell me the weather")), None),
        scen_interrupt("sustained_narrative_520ms", 520, 0.84, 12.0, true, Some((120, "um")), None),
        // Soft-spoken corrections (10)
        scen_interrupt("soft_actually_not_that", 340, 0.66, 6.5, true, Some((130, "actually not that")), None),
        scen_interrupt("soft_no_first_one", 320, 0.64, 6.0, true, Some((120, "no the first one")), None),
        scen_interrupt("soft_wait_a_sec", 300, 0.62, 5.5, true, Some((130, "wait a second")), None),
        scen_interrupt("soft_sorry_wrong_branch", 380, 0.65, 6.8, true, Some((140, "sorry wrong branch")), None),
        scen_interrupt("soft_change_tuesday", 400, 0.67, 7.0, true, Some((150, "change that to Tuesday")), None),
        scen_interrupt("soft_slow_down", 360, 0.63, 6.2, true, Some((140, "can you slow down")), None),
        scen_interrupt("soft_hold_on_gmail", 340, 0.61, 5.8, false, Some((140, "hold on check Gmail")), None),
        scen_interrupt("soft_keep_draft", 360, 0.60, 5.5, false, Some((130, "no keep the draft")), None),
        scen_interrupt("soft_sustained_420ms", 420, 0.62, 5.5, true, None, None),
        scen_interrupt("soft_sustained_460ms", 460, 0.58, 5.0, true, None, None),

        // =====================================================================
        // 40 NATURAL BACKCHANNELS (must Duck / Ignore, NEVER Interrupt!)
        // =====================================================================
        scen_backchannel("bc_mm_hmm_short", 220, 0.78, 9.0, 0.14, Some((120, "mm-hmm"))),
        scen_backchannel("bc_mm_hmm_drawn", 420, 0.76, 8.5, 0.12, Some((150, "mm-hmm"))),
        scen_backchannel("bc_mm_hmm_spaced", 260, 0.79, 9.5, 0.15, Some((130, "mm hmm"))),
        scen_backchannel("bc_mhm", 200, 0.75, 8.0, 0.14, Some((110, "mhm"))),
        scen_backchannel("bc_yeah", 180, 0.84, 11.0, 0.16, Some((100, "yeah"))),
        scen_backchannel("bc_yeah_soft", 210, 0.68, 6.5, 0.15, Some((110, "yeah"))),
        scen_backchannel("bc_yep", 160, 0.82, 10.5, 0.18, Some((90, "yep"))),
        scen_backchannel("bc_yup", 170, 0.80, 10.0, 0.18, Some((100, "yup"))),
        scen_backchannel("bc_yes", 190, 0.83, 11.5, 0.17, Some((100, "yes"))),
        scen_backchannel("bc_uh_huh", 240, 0.80, 9.5, 0.14, Some((120, "uh-huh"))),
        scen_backchannel("bc_uh_huh_spaced", 260, 0.78, 9.0, 0.15, Some((130, "uh huh"))),
        scen_backchannel("bc_uh_huh_drawn", 400, 0.76, 8.5, 0.13, Some((150, "uh-huh"))),
        scen_backchannel("bc_right", 200, 0.82, 10.5, 0.18, Some((110, "right"))),
        scen_backchannel("bc_right_right", 300, 0.80, 10.0, 0.17, Some((140, "right right"))),
        scen_backchannel("bc_okay", 220, 0.83, 11.0, 0.16, Some((110, "okay"))),
        scen_backchannel("bc_ok", 190, 0.81, 10.0, 0.16, Some((100, "ok"))),
        scen_backchannel("bc_okay_okay", 310, 0.79, 9.5, 0.15, Some((140, "okay okay"))),
        scen_backchannel("bc_cool", 200, 0.82, 10.5, 0.18, Some((110, "cool"))),
        scen_backchannel("bc_sure", 210, 0.80, 9.5, 0.19, Some((110, "sure"))),
        scen_backchannel("bc_got_it", 250, 0.84, 11.5, 0.18, Some((120, "got it"))),
        scen_backchannel("bc_gotcha", 230, 0.83, 11.0, 0.19, Some((120, "gotcha"))),
        scen_backchannel("bc_i_see", 260, 0.77, 8.5, 0.16, Some((130, "I see"))),
        scen_backchannel("bc_oh_i_see", 340, 0.78, 9.0, 0.16, Some((150, "oh I see"))),
        scen_backchannel("bc_makes_sense", 340, 0.81, 10.5, 0.17, Some((150, "makes sense"))),
        scen_backchannel("bc_that_makes_sense", 440, 0.80, 10.0, 0.17, Some((170, "that makes sense"))),
        scen_backchannel("bc_sounds_good", 320, 0.82, 11.0, 0.17, Some((150, "sounds good"))),
        scen_backchannel("bc_alright", 240, 0.79, 9.5, 0.16, Some((120, "alright"))),
        scen_backchannel("bc_all_right", 260, 0.79, 9.5, 0.16, Some((130, "all right"))),
        scen_backchannel("bc_fair_enough", 340, 0.78, 9.0, 0.17, Some((150, "fair enough"))),
        scen_backchannel("bc_for_sure", 290, 0.81, 10.5, 0.18, Some((140, "for sure"))),
        scen_backchannel("bc_oh_nice", 260, 0.80, 10.0, 0.18, Some((130, "oh nice"))),
        scen_backchannel("bc_oh_okay", 280, 0.79, 9.5, 0.15, Some((140, "oh okay"))),
        scen_backchannel("bc_yeah_got_it", 320, 0.82, 11.0, 0.17, Some((150, "yeah got it"))),
        scen_backchannel("bc_okay_got_it", 340, 0.81, 10.5, 0.17, Some((160, "okay got it"))),
        scen_backchannel("bc_good_point", 320, 0.80, 10.0, 0.17, Some((150, "good point"))),
        scen_backchannel("bc_no_worries", 340, 0.79, 9.5, 0.17, Some((150, "no worries"))),
        scen_backchannel("bc_brief_laugh_haha", 240, 0.74, 10.0, 0.34, Some((120, "haha"))),
        scen_backchannel("bc_brief_chuckle_heh", 180, 0.70, 8.5, 0.38, Some((100, "heh"))),
        scen_backchannel("bc_brief_sigh_acoustic", 220, 0.62, 6.5, 0.42, None),
        scen_backchannel("bc_brief_hum_acoustic", 260, 0.74, 7.5, 0.12, None),

        // =====================================================================
        // 20 ACOUSTIC TRANSIENTS (must 100% return Ignore — never Duck or Interrupt!)
        // =====================================================================
        // Desk thumps / mic bumps (5)
        scen_transient("tr_desk_thump_1", 40, 0.58, 22.0, true, 0.74, None),
        scen_transient("tr_desk_thump_2", 30, 0.65, 24.0, true, 0.68, None),
        scen_transient("tr_mic_bump_1", 40, 0.72, 20.0, true, 0.40, None),
        scen_transient("tr_mug_set_down", 40, 0.52, 18.0, true, 0.78, None),
        scen_transient("tr_chair_creak", 120, 0.32, 12.0, false, 0.70, None),
        // Keyboard clicks & typing bursts (5)
        scen_transient("tr_key_click_1", 20, 0.25, 14.0, false, 0.88, None),
        scen_transient("tr_key_click_2", 40, 0.34, 15.0, true, 0.84, None),
        scen_transient("tr_spacebar_thock", 40, 0.44, 17.0, true, 0.76, None),
        scen_transient("tr_typing_burst", 240, 0.38, 13.0, false, 0.82, None),
        scen_transient("tr_mouse_click", 20, 0.20, 11.0, false, 0.90, None),
        // Fan gusts, HVAC, coughs & sneezes (5)
        scen_transient("tr_fan_gust_1", 320, 0.35, 12.0, false, 0.76, None),
        scen_transient("tr_fan_gust_2", 440, 0.41, 14.0, false, 0.72, None),
        scen_transient("tr_cough_short", 180, 0.62, 19.0, true, 0.78, None),
        scen_transient("tr_cough_double", 300, 0.68, 21.0, true, 0.74, None),
        scen_transient("tr_throat_clear", 220, 0.59, 15.0, true, 0.68, None),
        // Residual speaker echo bursts (5)
        scen_transient("tr_echo_burst_1", 200, 0.68, 8.0, false, 0.18, None),
        scen_transient("tr_echo_burst_2", 340, 0.74, 10.0, false, 0.20, Some((140, "deployment finished cleanly"))),
        scen_transient("tr_echo_burst_3", 420, 0.78, 11.5, false, 0.19, Some((160, "on staging right now"))),
        scen_transient("tr_echo_burst_4", 260, 0.64, 7.5, false, 0.22, None),
        scen_transient("tr_echo_burst_5", 460, 0.79, 12.0, false, 0.21, Some((180, "the deployment finished"))),
    ]
}

#[test]
fn full_duplex_100_scenario_barge_in_vs_backchannel_benchmark() {
    let scenarios = build_100_scenarios();
    assert_eq!(scenarios.len(), 100);

    let mut ctrl = BargeInController::new();
    ctrl.set_bias_terms(["Ghostty", "Antje Worring", "LuxWallet"]);

    let mut true_int_total = 0usize;
    let mut true_int_recalled = 0usize;
    let mut interrupt_latencies_ms: Vec<f64> = Vec::new();
    let mut interrupt_misses: Vec<String> = Vec::new();

    let mut bc_total = 0usize;
    let mut bc_preserved = 0usize;
    let mut bc_ducked = 0usize;
    let mut bc_cutoffs: Vec<String> = Vec::new();

    let mut tr_total = 0usize;
    let mut tr_rejected = 0usize;
    let mut tr_leaks: Vec<String> = Vec::new();

    const STEP_MS: u32 = 10;

    for sc in &scenarios {
        ctrl.reset();
        ctrl.set_tts_speaking(true);
        ctrl.set_tts_utterance("The deployment finished cleanly on staging right now.");

        let mut interrupted_at_ms: Option<u32> = None;
        let mut saw_duck = false;
        let mut saw_any_non_ignore = false;

        let steps = sc.duration_ms.div_ceil(STEP_MS);
        for s in 1..=steps {
            let t_ms = s * STEP_MS;
            let tick = AcousticTick {
                vad_prob: sc.vad_prob,
                frame_ms: STEP_MS,
                speech_duration_ms: 0,
                rms_db_above_noise: sc.rms_db_above_noise,
                aec_double_talk: sc.aec_double_talk,
                zcr_cough_like: sc.zcr_cough_like,
            };
            let mut dec = ctrl.tick_acoustic(tick);
            if let Some((at, txt)) = sc.partial_1 {
                if t_ms == at {
                    dec = ctrl.update_partial_transcript(txt);
                }
            }
            if let Some((at, txt)) = sc.partial_2 {
                if t_ms == at {
                    dec = ctrl.update_partial_transcript(txt);
                }
            }
            match dec {
                BargeInDecision::Ignore => {}
                BargeInDecision::Duck { gain_db } => {
                    assert!(
                        (gain_db - DEFAULT_DUCK_GAIN_DB).abs() < 1e-4,
                        "{}: expected -4.0 dB duck, got {gain_db}",
                        sc.name
                    );
                    saw_duck = true;
                    saw_any_non_ignore = true;
                }
                BargeInDecision::Interrupt { .. } => {
                    saw_any_non_ignore = true;
                    if interrupted_at_ms.is_none() {
                        interrupted_at_ms = Some(t_ms);
                    }
                }
            }
        }

        match sc.class {
            ScenarioClass::TrueInterrupt => {
                true_int_total += 1;
                if let Some(lat) = interrupted_at_ms {
                    true_int_recalled += 1;
                    interrupt_latencies_ms.push(f64::from(lat));
                } else {
                    interrupt_misses.push(sc.name.to_string());
                }
            }
            ScenarioClass::Backchannel => {
                bc_total += 1;
                if interrupted_at_ms.is_none() {
                    bc_preserved += 1;
                    if saw_duck {
                        bc_ducked += 1;
                    }
                } else {
                    bc_cutoffs.push(format!("{} (cut at {:?} ms)", sc.name, interrupted_at_ms));
                }
            }
            ScenarioClass::AcousticTransient => {
                tr_total += 1;
                if !saw_any_non_ignore {
                    tr_rejected += 1;
                } else {
                    tr_leaks.push(format!(
                        "{} (duck={saw_duck}, int={interrupted_at_ms:?})",
                        sc.name
                    ));
                }
            }
        }
    }

    // Measure zero-allocation hot acoustic tick latency across 200,000 ticks.
    let mut bench_ctrl = BargeInController::new();
    let bench_ticks = [
        AcousticTick {
            vad_prob: 0.78,
            frame_ms: 10,
            speech_duration_ms: 0,
            rms_db_above_noise: 10.5,
            aec_double_talk: true,
            zcr_cough_like: 0.15,
        },
        AcousticTick {
            vad_prob: 0.30,
            frame_ms: 10,
            speech_duration_ms: 0,
            rms_db_above_noise: 12.0,
            aec_double_talk: false,
            zcr_cough_like: 0.82,
        },
        AcousticTick {
            vad_prob: 0.08,
            frame_ms: 10,
            speech_duration_ms: 0,
            rms_db_above_noise: 1.0,
            aec_double_talk: false,
            zcr_cough_like: 0.10,
        },
    ];
    for i in 0..1_000usize {
        let _ = std::hint::black_box(bench_ctrl.tick_acoustic(bench_ticks[i % bench_ticks.len()]));
    }
    let bench_iters = 200_000usize;
    let t0 = Instant::now();
    for i in 0..bench_iters {
        let dec = bench_ctrl.tick_acoustic(bench_ticks[i % bench_ticks.len()]);
        std::hint::black_box(dec);
    }
    let us_per_tick = (t0.elapsed().as_secs_f64() * 1e6) / (bench_iters as f64);

    let recall_pct = (true_int_recalled as f64 / true_int_total as f64) * 100.0;
    let preserve_pct = (bc_preserved as f64 / bc_total as f64) * 100.0;
    let reject_pct = (tr_rejected as f64 / tr_total as f64) * 100.0;
    let mean_lat_ms = if interrupt_latencies_ms.is_empty() {
        0.0
    } else {
        interrupt_latencies_ms.iter().sum::<f64>() / interrupt_latencies_ms.len() as f64
    };

    eprintln!("\n=== 100-Scenario Full-Duplex Backchannel vs True Barge-In Benchmark ===");
    eprintln!("| Metric                              | Result                         | Target   |");
    eprintln!("|-------------------------------------|--------------------------------|----------|");
    eprintln!(
        "| True Barge-In Recall                | {:2}/{:2} ({:5.1}%)                 | >= 97.5% |",
        true_int_recalled, true_int_total, recall_pct
    );
    eprintln!(
        "| Backchannel Non-Cutoff Preservation | {:2}/{:2} ({:5.1}%, ducked {:2}/{:2})  | >= 95.0% |",
        bc_preserved, bc_total, preserve_pct, bc_ducked, bc_total
    );
    eprintln!(
        "| Acoustic Transient Rejection        | {:2}/{:2} ({:5.1}%)                 |  100.0%  |",
        tr_rejected, tr_total, reject_pct
    );
    eprintln!(
        "| Mean Interrupt Detection Latency    | {:6.1} ms                      |  < 250ms |",
        mean_lat_ms
    );
    eprintln!(
        "| Hot Acoustic Tick Latency           | {:6.4} us/tick ({bench_iters} ticks) | < 5.0 us |",
        us_per_tick
    );
    eprintln!("=======================================================================\n");

    assert!(
        interrupt_misses.is_empty(),
        "missed true barge-ins: {interrupt_misses:?}"
    );
    assert!(
        bc_cutoffs.is_empty(),
        "falsely cut off backchannels: {bc_cutoffs:?}"
    );
    assert!(
        tr_leaks.is_empty(),
        "acoustic transient leaks: {tr_leaks:?}"
    );
    assert_eq!(true_int_total, 40);
    assert_eq!(bc_total, 40);
    assert_eq!(tr_total, 20);
    assert!(recall_pct >= 97.5, "recall {recall_pct:.1}% < 97.5%");
    assert!(
        preserve_pct >= 95.0,
        "backchannel preservation {preserve_pct:.1}% < 95.0%"
    );
    assert!(
        (reject_pct - 100.0).abs() < 1e-9,
        "transient rejection {reject_pct:.1}% != 100%"
    );
    assert!(
        us_per_tick < 5.0,
        "hot acoustic tick exceeded 5.0 us/tick: {us_per_tick:.4} us"
    );
}
