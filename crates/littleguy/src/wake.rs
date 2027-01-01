//! When the assistant wakes on its own: the morning brief and the heartbeat
//! (ADR 0021).
//!
//! The engine keeps one heartbeat timer per agent, and it runs on an
//! interval only. Both the brief and the heartbeat need it. So the daemon
//! plans every wake here and aims the one timer at the earliest: it sends
//! one `Control::SetHeartbeat` whose interval is the time from now to that
//! wake. After the tick runs, the engine books the next tick one interval
//! later. That time is wrong, so the daemon arms the next wake.
//!
//! The op key names what an arm sets: the kind, the time of the wake and a
//! digest of the setting less its interval (ADR 0045). A retry of one arm
//! keeps its key, also across a restart, so the engine applies it once. The
//! interval follows from the time of the wake, so the key leaves it out.
//! Two arms that set different things at one time get two keys, so neither
//! is dropped. The engine can still drop an arm whose key went out before a
//! later arm replaced it. The daemon then reads the setting that the engine
//! holds. When it differs, the daemon sends the arm again under a key that
//! names that setting ([`Arm::over`]).
//!
//! - **The brief** wakes at each slot of `brief.schedule`.
//! - **The heartbeat** wakes `every_minutes` after the last arm, outside
//!   its quiet hours. Its ticks ask the precheck ([`Due`]) first, which
//!   skips a tick with no model call when no goal is due and no idea waits.
//! - **A reflection** wakes once, soon after a memory consolidation pass,
//!   so the assistant files ideas from what the pass learned (ADR 0022).
//!   Its tick asks the precheck too. It runs only while its pass is
//!   pending ([`PendingPass`]), so one pass costs one model call at most.
//! - **A follow-up** wakes at the next wake that the assistant booked with
//!   `wake` (ADR 0023). Its prompt is fixed: the text of the wake stays
//!   in the store, where `list_plans` shows it. Its tick asks the precheck
//!   too, which skips it when the owner took back each wake that was due
//!   (ADR `an-undone-wake-asks-no-model`).
//!
//! When a one-shot wake ran and nothing else is planned, the plan turns the
//! engine timer off. Otherwise the engine would book the same tick again.
//!
//! Each tick prompt starts with a mark, so the history shows its answer as
//! the assistant speaking on its own ([`is_tick`]). A tick is unattended. Its
//! tools may read, and they may write the assistant's own bookkeeping
//! (`Internal`). The workspace is read-only on a tick: the engine keeps no
//! workspace change of a read-only run, so the file tools that change it
//! are `Write`, which the engine refuses there. One tool is the exception:
//! `run_script` is `ReadOnly`, so a script that the owner accepted keeps
//! what it changes (ADR 0046).
//!
//! With a grant of `[permissions]`, each arm lets the tick act
//! ([`tick`]). The engine then keeps the workspace of the tick. The tick
//! rule of [`crate::ticks`] refuses each other tool that writes or acts
//! outside (ADR `a-tick-writes-its-workspace`).

use std::sync::Arc;
#[cfg(feature = "followups")]
use std::sync::atomic::AtomicI64;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use anyhow::{Result, bail};
use autumn_harvest::policy::Schedule;
use autumn_harvest_agent::agent::MIN_CUSTOM_HEARTBEAT_SECS;
use autumn_harvest_agent::{AgentHeartbeat, AgentOp, Control, HeartbeatSetting};
#[cfg(any(feature = "heartbeat", feature = "reflection", feature = "followups"))]
use autumn_harvest_agent::{BoxFuture, HeartbeatTask, Precheck};
use jiff::Timestamp;

use autumn_harvest::schedule_plan::next_fire_after;
#[cfg(feature = "heartbeat")]
use littleguy_core::QuietHours;
use littleguy_core::tick_target::TickKind;
use littleguy_core::{BriefConfig, HeartbeatConfig};
#[cfg(any(feature = "heartbeat", feature = "followups"))]
use littleguy_stores::SqliteStores;

/// The first line of the prompt of a brief tick.
pub const BRIEF_MARK: &str = "[littleguy brief]";

/// The first line of the prompt of a heartbeat tick.
pub const HEARTBEAT_MARK: &str = "[littleguy heartbeat]";

/// The first line of the prompt of a reflection tick.
pub const REFLECT_MARK: &str = "[littleguy reflection]";

/// The prefix of the op key that arms one reflection. The id of the pass
/// follows.
#[cfg(feature = "reflection")]
pub const REFLECT_KEY: &str = "reflect:";

/// The first line of the prompt of a follow-up tick.
pub const FOLLOWUP_MARK: &str = "[littleguy follow-up]";

/// The prefix of the op key that arms one follow-up.
#[cfg(feature = "followups")]
pub const FOLLOWUP_KEY: &str = "followup:";

/// The instruction of a follow-up tick. It is fixed: the text that the
/// model wrote stays in the store, so it never becomes a user message.
#[cfg(feature = "followups")]
pub const FOLLOWUP_PROMPT: &str = "A wake that you booked with wake is due. Call \
     list_plans: each wake with `due` true says what to look at. Look, and note what you \
     found on the goal or idea it concerns with plan. Book another wake only if you must look again. \
     Reply with exactly HEARTBEAT_OK unless the owner should know something now.";

/// What a reflection tick does with the facts that its prompt lists. The
/// prompt says what the pass did first ([`crate::reflection`]).
#[cfg(all(feature = "reflection", feature = "skills"))]
pub const REFLECT_WITH_SKILLS: &str = "Call list_plans. For anything worth planning or \
     researching that is not an idea yet, file one with plan action add_idea. Add what \
     you now know to a related open idea with action research_idea. Do not file an idea \
     that exists. Propose a goal only when an idea is clearly worth doing. When what you \
     now know answers an open idea that needs no goal, conclude it with action \
     conclude_idea. If you found a way of \
     doing something that you will need again, draft a skill with propose_skill. Reply \
     with exactly HEARTBEAT_OK unless the owner should know something now.";

/// What a reflection tick does: with a skill draft when `skills` are on.
#[cfg(feature = "reflection")]
#[must_use]
pub const fn reflect_prompt(skills: bool) -> &'static str {
    #[cfg(feature = "skills")]
    if skills {
        return REFLECT_WITH_SKILLS;
    }
    #[cfg(not(feature = "skills"))]
    let _ = skills;
    REFLECT_PROMPT
}

/// What a reflection tick does when the assistant has no skills: in a build
/// without them, or with no `[refine]` section.
#[cfg(feature = "reflection")]
pub const REFLECT_PROMPT: &str = "Call list_plans. For anything worth planning or \
     researching that is not an idea yet, file one with plan action add_idea. Add what \
     you now know to a related open idea with action research_idea. Do not file an idea \
     that exists. Propose a goal only when an idea is clearly worth doing. When what you \
     now know answers an open idea that needs no goal, conclude it with action \
     conclude_idea. Reply with exactly \
     HEARTBEAT_OK unless the owner should know something now.";

/// The prefix of the op key that arms one brief slot.
pub const BRIEF_KEY: &str = "brief:";

/// The prefix of the op key that arms one heartbeat.
#[cfg(feature = "heartbeat")]
pub const HEARTBEAT_KEY: &str = "heartbeat:";

/// The prefix of the op key that turns the engine timer off.
pub const OFF_KEY: &str = "wake-off:";

/// The time after a wake that the daemon waits for its tick. A tick that
/// has not run by then never comes, for example on a paused agent. The
/// daemon then arms the next wake.
pub const GRACE: jiff::SignedDuration = jiff::SignedDuration::from_hours(1);

/// Whether `text` is the prompt of a tick, not a message of a person.
#[must_use]
pub fn is_tick(text: &str) -> bool {
    [BRIEF_MARK, HEARTBEAT_MARK, REFLECT_MARK, FOLLOWUP_MARK]
        .iter()
        .any(|mark| text.starts_with(mark))
}

/// The kind of the wake that `held`, the setting of the engine timer, runs.
/// Its prompt starts with the mark of its kind.
#[must_use]
pub fn held_kind(held: &HeartbeatSetting) -> TickKind {
    match held {
        HeartbeatSetting::Custom { heartbeat } if heartbeat.prompt.starts_with(BRIEF_MARK) => {
            TickKind::Brief
        }
        HeartbeatSetting::Custom { heartbeat } if heartbeat.prompt.starts_with(HEARTBEAT_MARK) => {
            TickKind::Heartbeat
        }
        _ => TickKind::Other,
    }
}

/// The kind of the plan that `held` runs, or `None` when no plan of this
/// build arms it.
pub fn planned_kind(held: &HeartbeatSetting) -> Option<Kind> {
    let HeartbeatSetting::Custom { heartbeat } = held else {
        return None;
    };
    let marks = [
        (BRIEF_MARK, Kind::Brief),
        #[cfg(feature = "heartbeat")]
        (HEARTBEAT_MARK, Kind::Heartbeat),
        #[cfg(feature = "reflection")]
        (REFLECT_MARK, Kind::Reflection),
        #[cfg(feature = "followups")]
        (FOLLOWUP_MARK, Kind::Followup),
    ];
    marks
        .into_iter()
        .find(|(mark, _)| heartbeat.prompt.starts_with(mark))
        .map(|(_, kind)| kind)
}

/// The prompt of a tick: the mark, then the instruction.
fn marked(mark: &str, prompt: &str) -> String {
    format!("{mark}\n{prompt}")
}

/// The read-only heartbeat that ticks `every` from now with `prompt`.
///
/// A tick may keep its progress notes (ADR 0043). Without that flag the
/// engine gives a tick no context reset, so a long tick stops at the
/// request cap. The engine keeps the flag only when the profile heartbeat
/// sets it too (`AgentHeartbeat::narrowed`). The flag grants no action,
/// but it gives the tick the `memory` tool. So a [`Wake`] sets it again
/// on each arm, from its plan.
#[must_use]
pub fn heartbeat(prompt: &str, every: Duration) -> AgentHeartbeat {
    let mut beat = AgentHeartbeat::every(every).prompt(prompt);
    // autumn-harvest-agent 0.11 has no builder for this flag.
    beat.allow_memory_writes = true;
    beat
}

/// [`heartbeat`], with the actions of a tick when `actions` is set (ADR
/// `a-tick-writes-its-workspace`). The engine keeps the flag only when the
/// profile heartbeat sets it too. The tick rule then takes back each action
/// save a change of the workspace.
#[must_use]
pub fn tick(prompt: &str, every: Duration, actions: bool) -> AgentHeartbeat {
    let mut beat = heartbeat(prompt, every);
    beat.allow_actions = actions;
    beat
}

/// `beat` on the harness model `model`, when one is set. The model is in
/// the setting, so it is in the digest of the key of the arm too.
#[cfg(any(feature = "heartbeat", feature = "reflection"))]
fn unhurried(mut beat: AgentHeartbeat, model: Option<&str>) -> AgentHeartbeat {
    if let Some(model) = model {
        beat.model = Some(model.to_owned());
    }
    beat
}

/// One arm of the engine timer: the op and its key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arm {
    /// The op key. It names the wake and what the arm sets.
    pub key: String,
    /// The `Control::SetHeartbeat` op.
    pub op: AgentOp,
}

impl Arm {
    /// The arm that sets `setting`, keyed by `prefix`, the time of the
    /// wake, and a digest of the setting.
    fn keyed(prefix: &str, at: Timestamp, setting: HeartbeatSetting) -> Self {
        Self {
            key: format!(
                "{prefix}{}#{:016x}",
                crate::stamp::rfc3339(at),
                digest(&setting)
            ),
            op: AgentOp::Control(Control::SetHeartbeat { setting }),
        }
    }

    /// The setting that this arm sends.
    const fn setting(&self) -> Option<&HeartbeatSetting> {
        match &self.op {
            AgentOp::Control(Control::SetHeartbeat { setting }) => Some(setting),
            _ => None,
        }
    }

    /// Whether the engine holds what this arm sets, when it holds `held`.
    /// The engine narrows a custom heartbeat under the profile, so only the
    /// prompt and the precheck count. Each kind of wake has its own prompt.
    #[must_use]
    pub fn holds(&self, held: &HeartbeatSetting) -> bool {
        match (self.setting(), held) {
            (Some(HeartbeatSetting::Off), HeartbeatSetting::Off)
            | (Some(HeartbeatSetting::Profile), HeartbeatSetting::Profile) => true,
            (
                Some(HeartbeatSetting::Custom { heartbeat: ours }),
                HeartbeatSetting::Custom { heartbeat: theirs },
            ) => ours.prompt == theirs.prompt && ours.precheck == theirs.precheck,
            _ => false,
        }
    }

    /// This arm again, for an engine that dropped its key and holds
    /// `held`. The new key adds a digest of `held`. So the arm goes out
    /// once over each setting that replaced it, and a retry keeps the key.
    #[must_use]
    pub fn over(&self, held: &HeartbeatSetting) -> Self {
        Self {
            key: format!("{}~{:016x}", self.key, digest(held)),
            op: self.op.clone(),
        }
    }
}

/// A digest of what `setting` sets, less its interval. The interval
/// follows from the time of the wake, which the key holds already.
fn digest(setting: &HeartbeatSetting) -> u64 {
    let text = match setting {
        HeartbeatSetting::Custom { heartbeat } => {
            let mut what = heartbeat.clone();
            what.every_secs = 0;
            serde_json::to_string(&HeartbeatSetting::Custom { heartbeat: what })
        }
        other => serde_json::to_string(other),
    };
    // A setting always serializes. An empty text still leaves the kind and
    // the time in the key.
    crate::fnv::fnv1a(&text.unwrap_or_default())
}

/// The op that turns the engine timer off, keyed by `now`.
#[must_use]
pub fn off(now: Timestamp) -> Arm {
    Arm {
        key: format!("{OFF_KEY}{}", crate::stamp::rfc3339(now)),
        op: AgentOp::Control(Control::SetHeartbeat {
            setting: HeartbeatSetting::Off,
        }),
    }
}

/// The consolidation pass whose reflection may still run. The plan sets it
/// with [`Wake::reflect`]. The reflection precheck takes it, so a pass wakes
/// one reflection tick at most, whatever the engine timer holds. The daemon
/// clears it when it sees the reflection tick ran.
#[cfg(feature = "reflection")]
#[derive(Debug, Default)]
pub struct PendingPass(std::sync::Mutex<Option<String>>);

#[cfg(feature = "reflection")]
impl PendingPass {
    fn slot(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        // The slot holds one id. A panic while it is held leaves a whole
        // value, so a poisoned lock is safe to use.
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn set(&self, pass: &str) {
        *self.slot() = Some(pass.to_owned());
    }

    /// The pending pass, which is no longer pending after this call.
    pub fn take(&self) -> Option<String> {
        self.slot().take()
    }

    /// The pending pass, which stays pending.
    #[cfg(test)]
    #[must_use]
    pub fn get(&self) -> Option<String> {
        self.slot().clone()
    }

    /// Whether `pass` waits for its reflection.
    #[must_use]
    pub fn is(&self, pass: &str) -> bool {
        self.slot().as_deref() == Some(pass)
    }

    /// Whether a pass waits for its reflection.
    #[cfg(feature = "memory-cleanup")]
    #[must_use]
    pub fn waits(&self) -> bool {
        self.slot().is_some()
    }
}

/// What a wake is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A slot of the morning brief.
    Brief,
    /// A heartbeat.
    #[cfg(feature = "heartbeat")]
    Heartbeat,
    /// A reflection after a consolidation pass.
    #[cfg(feature = "reflection")]
    Reflection,
    /// A wake that the assistant booked.
    #[cfg(feature = "followups")]
    Followup,
}

impl Kind {
    /// The name in the tick log and in the next wake kind of a hook
    /// answer (ADR `the-next-wake-names-its-kind`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Brief => "brief",
            #[cfg(feature = "heartbeat")]
            Self::Heartbeat => "heartbeat",
            #[cfg(feature = "reflection")]
            Self::Reflection => "reflection",
            #[cfg(feature = "followups")]
            Self::Followup => "follow-up",
        }
    }

    /// The kind that a delivery reads.
    const fn delivered(self) -> TickKind {
        match self {
            Self::Brief => TickKind::Brief,
            #[cfg(feature = "heartbeat")]
            Self::Heartbeat => TickKind::Heartbeat,
            #[cfg(feature = "reflection")]
            Self::Reflection => TickKind::Other,
            #[cfg(feature = "followups")]
            Self::Followup => TickKind::Other,
        }
    }
}

/// The kind of the wake that is armed now. The plan sets it, and the
/// delivery of the assistant reads it when a tick answers.
#[derive(Debug, Default)]
pub struct ArmedKind(AtomicU8);

impl ArmedKind {
    const BRIEF: u8 = 1;
    const HEARTBEAT: u8 = 2;

    /// Keeps `kind`.
    pub fn set(&self, kind: TickKind) {
        let value = match kind {
            TickKind::Other => 0,
            TickKind::Brief => Self::BRIEF,
            TickKind::Heartbeat => Self::HEARTBEAT,
        };
        self.0.store(value, Ordering::SeqCst);
    }

    /// The kind that was set last, or [`TickKind::Other`].
    #[must_use]
    pub fn get(&self) -> TickKind {
        match self.0.load(Ordering::SeqCst) {
            Self::BRIEF => TickKind::Brief,
            Self::HEARTBEAT => TickKind::Heartbeat,
            _ => TickKind::Other,
        }
    }
}

/// The time of the wake that the engine timer runs next, in epoch
/// milliseconds. The daemon sets it with each arm, and the precheck of a
/// follow-up reads it.
///
/// The tick ends the booked wakes up to this time. So the precheck asks for
/// the same wakes, and the clock of the host has no part in the answer.
#[cfg(feature = "followups")]
#[derive(Debug)]
pub struct TickTime(AtomicI64);

#[cfg(feature = "followups")]
impl Default for TickTime {
    /// With no time known, each wake that waits is due. The tick then runs.
    fn default() -> Self {
        Self(AtomicI64::new(i64::MAX))
    }
}

#[cfg(feature = "followups")]
impl TickTime {
    /// Keeps `at_ms`.
    pub fn set(&self, at_ms: i64) {
        self.0.store(at_ms, Ordering::SeqCst);
    }

    /// The time that was set last.
    #[must_use]
    pub fn get(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// What the precheck decided for the last heartbeat or follow-up tick, for
/// the tick log.
#[cfg(any(feature = "heartbeat", feature = "followups"))]
#[derive(Debug, Default)]
pub struct Verdict(AtomicU8);

#[cfg(any(feature = "heartbeat", feature = "followups"))]
impl Verdict {
    /// No verdict since the last read. Only the tick log reads one.
    #[cfg(any(feature = "self-debug", test))]
    const UNKNOWN: u8 = 0;
    const RAN: u8 = 1;
    const SKIPPED: u8 = 2;

    fn set(&self, ran: bool) {
        let value = if ran { Self::RAN } else { Self::SKIPPED };
        self.0.store(value, Ordering::SeqCst);
    }

    /// Whether the precheck skipped the last tick that asked, and forgets it.
    /// `None` when no precheck ran since.
    #[cfg(any(feature = "self-debug", test))]
    #[must_use]
    pub fn take_skipped(&self) -> Option<bool> {
        match self.0.swap(Self::UNKNOWN, Ordering::SeqCst) {
            Self::RAN => Some(false),
            Self::SKIPPED => Some(true),
            _ => None,
        }
    }
}

/// The wake that the engine timer aims at, and the tick count at the arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Armed {
    at: Timestamp,
    kind: Kind,
    ticks: u64,
    /// When the wait for the tick starts: `at`, or the start of a daemon
    /// that found the wake overdue. [`GRACE`] counts from here.
    since: Timestamp,
    /// Whether the plan held a booked wake at the arm. Only then does the
    /// tick end the booked wakes up to its time.
    #[cfg(feature = "followups")]
    booked: bool,
}

/// The daily window with no heartbeat, as two cron times.
#[cfg(feature = "heartbeat")]
#[derive(Debug, Clone)]
struct Quiet {
    start: Schedule,
    end: Schedule,
}

#[cfg(feature = "heartbeat")]
impl Quiet {
    fn new(hours: QuietHours, timezone: &str) -> Self {
        let at = |minutes: u16| Schedule::CronInTimezone {
            expr: format!("{} {} * * *", minutes % 60, minutes / 60),
            tz: timezone.to_owned(),
        };
        Self {
            start: at(hours.start),
            end: at(hours.end),
        }
    }

    /// `at`, or the end of the quiet window that holds it. A time is quiet
    /// when the window ends before it starts again.
    fn after(&self, at: Timestamp) -> Option<Timestamp> {
        let end = next_fire_after(&self.end, at)?;
        let start = next_fire_after(&self.start, at)?;
        Some(if end < start { end } else { at })
    }
}

/// The heartbeat part of the plan.
#[cfg(feature = "heartbeat")]
#[derive(Debug, Clone)]
struct Beat {
    every: jiff::SignedDuration,
    quiet: Option<Quiet>,
    prompt: String,
}

#[cfg(feature = "heartbeat")]
impl Beat {
    fn next(&self, now: Timestamp) -> Option<Timestamp> {
        let at = now + self.every;
        self.quiet
            .as_ref()
            .map_or(Some(at), |quiet| quiet.after(at))
    }
}

/// The brief part of the plan.
#[derive(Debug, Clone)]
struct Brief {
    schedule: Schedule,
    prompt: String,
}

/// What each tick of a plan may do beside its read-only work.
#[derive(Debug, Clone, Copy, Default)]
struct Grants {
    /// Whether a tick may change its workspace (ADR
    /// `a-tick-writes-its-workspace`).
    actions: bool,
    /// Whether a tick keeps its progress notes (ADR 0043). The same engine
    /// flag gives the tick the `memory` tool.
    keep_notes: bool,
}

/// The plan of every wake.
#[derive(Debug, Clone)]
pub struct Wake {
    brief: Option<Brief>,
    #[cfg(feature = "heartbeat")]
    beat: Option<Beat>,
    /// The pass that waits for its reflection, and the prompt that says
    /// what it did.
    #[cfg(feature = "reflection")]
    reflect: Option<(String, String)>,
    /// Whether the planned reflection may write the memory blocks: it
    /// cleans up a full block (ADR `memory-makes-room`).
    #[cfg(feature = "reflection")]
    reflect_writes: bool,
    /// The next wake that the assistant booked.
    #[cfg(feature = "followups")]
    followup: Option<Timestamp>,
    armed: Option<Armed>,
    /// Whether a planned reflection or a change to the booked wakes
    /// replaced the armed wake. The next call to [`arm`](Self::arm) arms
    /// again. It stops the timer when the plan holds nothing else. A due
    /// wake keeps its arm until its tick ends (issue #584).
    replaced: bool,
    /// The kind of the wake that is armed now. The deliveries read it, so a
    /// heartbeat answer never goes out as a brief.
    armed_kind: Arc<ArmedKind>,
    /// The time zone of the clock line of each tick (ADR 0065). With
    /// `None`, a tick has no clock line.
    #[cfg(feature = "clock")]
    zone: Option<jiff::tz::TimeZone>,
    /// Whether the zone changed since the last arm.
    #[cfg(feature = "clock")]
    rezone: bool,
    /// What each tick of this plan may do.
    grants: Grants,
    /// The harness model of a heartbeat and a reflection, such as the batch
    /// model (ADR `unhurried-turns-go-by-batch`). `None` is the live model.
    unattended: Option<&'static str>,
}

impl Wake {
    /// The plan of `brief` and `beat`, or `None` with neither. Nothing is
    /// armed yet. `armed_kind` is shared with the deliveries.
    ///
    /// # Errors
    ///
    /// Returns an error when a schedule has no time after `now`, for
    /// example a bad cron field or an unknown time zone.
    pub fn new(
        brief: Option<&BriefConfig>,
        beat: Option<&HeartbeatConfig>,
        armed_kind: Arc<ArmedKind>,
        now: Timestamp,
    ) -> Result<Option<Self>> {
        let brief = brief
            .map(|config| {
                let schedule = Schedule::CronInTimezone {
                    expr: config.schedule.clone(),
                    tz: config.timezone.clone(),
                };
                if next_fire_after(&schedule, now).is_none() {
                    bail!(
                        "brief.schedule `{}` in `{}` is not a schedule",
                        config.schedule,
                        config.timezone
                    );
                }
                Ok(Brief {
                    schedule,
                    prompt: marked(BRIEF_MARK, &config.prompt),
                })
            })
            .transpose()?;
        #[cfg(not(feature = "heartbeat"))]
        if beat.is_some() {
            bail!(crate::features::missing("[heartbeat]", "heartbeat"));
        }
        #[cfg(feature = "heartbeat")]
        let beat = beat
            .map(|config| {
                let quiet = config
                    .quiet
                    .map(|hours| Quiet::new(hours, &config.timezone));
                if quiet
                    .as_ref()
                    .is_some_and(|quiet| quiet.after(now).is_none())
                {
                    bail!(
                        "heartbeat.timezone `{}` is not a time zone",
                        config.timezone
                    );
                }
                Ok(Beat {
                    every: jiff::SignedDuration::from_mins(i64::from(config.every_minutes)),
                    quiet,
                    prompt: marked(HEARTBEAT_MARK, &config.prompt),
                })
            })
            .transpose()?;
        #[cfg(not(feature = "heartbeat"))]
        let no_beat = true;
        #[cfg(feature = "heartbeat")]
        let no_beat = beat.is_none();
        if brief.is_none() && no_beat {
            return Ok(None);
        }
        Ok(Some(Self {
            brief,
            #[cfg(feature = "heartbeat")]
            beat,
            #[cfg(feature = "reflection")]
            reflect: None,
            #[cfg(feature = "reflection")]
            reflect_writes: false,
            #[cfg(feature = "followups")]
            followup: None,
            armed: None,
            replaced: false,
            armed_kind,
            #[cfg(feature = "clock")]
            zone: Some(jiff::tz::TimeZone::UTC),
            #[cfg(feature = "clock")]
            rezone: false,
            grants: Grants {
                actions: false,
                keep_notes: false,
            },
            unattended: None,
        }))
    }

    /// A plan with no brief and no heartbeat, for a reflection, a booked
    /// wake or an overdue wake alone.
    #[must_use]
    pub const fn idle(armed_kind: Arc<ArmedKind>) -> Self {
        Self {
            brief: None,
            #[cfg(feature = "heartbeat")]
            beat: None,
            #[cfg(feature = "reflection")]
            reflect: None,
            #[cfg(feature = "reflection")]
            reflect_writes: false,
            #[cfg(feature = "followups")]
            followup: None,
            armed: None,
            replaced: false,
            armed_kind,
            #[cfg(feature = "clock")]
            zone: Some(jiff::tz::TimeZone::UTC),
            #[cfg(feature = "clock")]
            rezone: false,
            grants: Grants {
                actions: false,
                keep_notes: false,
            },
            unattended: None,
        }
    }

    /// The kind and the time of the wake in `held`, when the engine timer
    /// booked it for `due_ms` and that time has passed at `now`. Its tick
    /// did not end yet: the end of a tick books a later time.
    #[must_use]
    pub fn overdue(
        held: &HeartbeatSetting,
        due_ms: Option<i64>,
        now: Timestamp,
    ) -> Option<(Kind, Timestamp)> {
        let at = crate::stamp::from_millis(due_ms?)?;
        let kind = planned_kind(held)?;
        (at <= now).then_some((kind, at))
    }

    /// Takes the overdue wake of `kind` at `at` from the engine timer, at
    /// the start of a daemon. An earlier daemon armed it. The plan then
    /// waits for its tick as if it had armed the wake itself, so
    /// [`ran`](Self::ran) reports it (issue #585). `ticks` is the tick
    /// count of the assistant, which a tick that is still open did not
    /// move in the state.
    ///
    /// The wait counts from `now`, because the time while the daemon was
    /// down says nothing about the tick.
    ///
    /// Only a follow-up ends booked wakes here, and only with `plans` on.
    /// The arm of another kind may have held none. With plans off, the tick
    /// has no tool that reads the wakes. A wake that nobody looked at must
    /// stay.
    pub fn take_over(
        &mut self,
        kind: Kind,
        at: Timestamp,
        now: Timestamp,
        ticks: u64,
        plans: bool,
    ) {
        #[cfg(not(feature = "followups"))]
        let _ = plans;
        self.armed = Some(Armed {
            at,
            kind,
            ticks,
            since: now,
            #[cfg(feature = "followups")]
            booked: plans && kind == Kind::Followup,
        });
        self.armed_kind.set(kind.delivered());
    }

    /// Whether an earlier daemon armed the wake that this plan waits for.
    #[cfg(all(feature = "reflection", feature = "self-debug"))]
    #[must_use]
    pub fn taken_over(&self) -> bool {
        self.armed.is_some_and(|armed| armed.since > armed.at)
    }

    /// Lets each tick that this plan arms from now on change its workspace
    /// (ADR `a-tick-writes-its-workspace`). The engine keeps the flag only
    /// when the profile heartbeat sets it too, and the daemon sets it there
    /// only with the tick rule on. A wake that is armed already keeps its
    /// flag. With the flag off in the profile, the engine drops it there.
    pub const fn set_actions(&mut self, on: bool) {
        self.grants.actions = on;
    }

    /// Lets each tick that this plan arms from now on keep its progress
    /// notes (ADR 0043). The engine flag also gives the tick the `memory`
    /// tool, so the daemon sets it only with `[compaction]`. A clean-up arm
    /// sets the flag also without it (ADR `memory-makes-room`).
    pub const fn set_keep_notes(&mut self, on: bool) {
        self.grants.keep_notes = on;
    }

    /// Runs each heartbeat and each reflection that this plan arms from
    /// now on on the harness model `model`, such as the batch model (ADR
    /// `unhurried-turns-go-by-batch`). The brief and a booked wake keep
    /// the live model: the owner set their time.
    pub const fn set_unattended(&mut self, model: Option<&'static str>) {
        self.unattended = model;
    }

    /// Sets the time zone of the clock line of each tick, or `None` for no
    /// line. The zone is UTC until this call.
    #[cfg(feature = "clock")]
    pub fn set_zone(&mut self, zone: Option<jiff::tz::TimeZone>) {
        if zone != self.zone {
            self.zone = zone;
            self.rezone = true;
        }
    }

    /// The armed wake again, when the clock zone changed since its arm and
    /// it is not due yet. It keeps its time, so only its clock line
    /// changes, and its new digest gives it a new key (ADR 0065). A
    /// reflection comes at once, so it keeps its arm.
    #[cfg(feature = "clock")]
    fn rezoned(&mut self, armed: Armed, now: Timestamp) -> Option<Arm> {
        if !self.rezone || now >= armed.at {
            return None;
        }
        #[cfg(feature = "reflection")]
        if armed.kind == Kind::Reflection {
            return None;
        }
        Some(self.build(armed.kind, armed.at, now))
    }

    /// With no clock, an armed wake never changes.
    #[cfg(not(feature = "clock"))]
    #[expect(
        clippy::unused_self,
        clippy::needless_pass_by_ref_mut,
        reason = "one signature for both builds"
    )]
    const fn rezoned(&mut self, _armed: Armed, _now: Timestamp) -> Option<Arm> {
        None
    }

    /// Sets the next wake that the assistant booked, at `now`. A sooner
    /// wake replaces the arm that waits, and so does a change to the
    /// follow-up that is armed.
    #[cfg(feature = "followups")]
    pub fn set_followup(&mut self, next: Option<Timestamp>, now: Timestamp) {
        if next == self.followup {
            return;
        }
        self.followup = next;
        let replace = self.armed.is_some_and(|armed| {
            // A reflection comes at the soonest time, so no wake comes
            // before it. Its arm stays.
            #[cfg(feature = "reflection")]
            let reflection = armed.kind == Kind::Reflection;
            #[cfg(not(feature = "reflection"))]
            let reflection = false;
            armed.at > now
                && !reflection
                && (armed.kind == Kind::Followup || next.is_some_and(|at| at < armed.at))
        });
        // The armed wake stays until the next call to `arm`. That call
        // stops the timer when the plan holds nothing else.
        self.replaced |= replace;
    }

    /// Takes over the arm of `old`, the plan before a reload, when its wake
    /// is due at `now`. Its tick can still be open, for example while it
    /// waits to ask the model again. The new plan then arms the next wake
    /// after that tick, so the answer keeps its kind (issue #584).
    pub fn keep_due(&mut self, old: &Self, now: Timestamp) {
        if let Some(armed) = old.armed.filter(|armed| armed.at <= now) {
            self.armed = Some(armed);
        }
    }

    /// The time and the kind of the armed wake, when its tick ran: it
    /// passed, and the tick count moved since the arm. The flag is true
    /// when the plan held a booked wake at the arm.
    #[cfg(any(feature = "followups", feature = "self-debug"))]
    #[must_use]
    pub fn ran(&self, now: Timestamp, ticks: u64) -> Option<(Timestamp, Kind, bool)> {
        self.armed
            .filter(|armed| armed.at <= now && ticks > armed.ticks)
            .map(|armed| {
                #[cfg(feature = "followups")]
                let booked = armed.booked;
                #[cfg(not(feature = "followups"))]
                let booked = false;
                (armed.at, armed.kind, booked)
            })
    }

    /// The pass whose reflection is planned but not armed yet, and its
    /// prompt.
    #[cfg(all(test, feature = "reflection"))]
    #[must_use]
    pub fn pending_reflection(&self) -> Option<(String, String)> {
        self.reflect.clone()
    }

    /// Plans one reflection on the consolidation pass `pass` with `prompt`,
    /// as the next wake. It replaces the arm that waits, which the next arm
    /// books again. A due wake ends its tick first. `pending` is what the
    /// reflection precheck reads.
    #[cfg(all(test, feature = "reflection"))]
    pub fn reflect(&mut self, pass: &str, prompt: &str, pending: &PendingPass) {
        self.reflect_with(pass, prompt, pending, false);
    }

    /// [`reflect`](Self::reflect), and with `writes` the tick may write the
    /// memory blocks. Only a clean-up sets it (ADR `memory-makes-room`).
    /// The engine keeps it only when the profile heartbeat allows it too.
    #[cfg(feature = "reflection")]
    pub fn reflect_with(&mut self, pass: &str, prompt: &str, pending: &PendingPass, writes: bool) {
        self.reflect = Some((pass.to_owned(), prompt.to_owned()));
        self.reflect_writes = writes;
        pending.set(pass);
        // The answer of a reflection goes to no chat, so its arm can go. Any
        // other arm stays until the next call to `arm`.
        if self
            .armed
            .is_some_and(|armed| armed.kind == Kind::Reflection)
        {
            self.armed = None;
        }
        self.replaced = true;
    }

    /// Forgets the arm that waits, so the next [`arm`](Self::arm) arms
    /// again. The daemon calls it when the engine dropped the arm.
    pub const fn forget_arm(&mut self) {
        self.armed = None;
    }

    /// The wake that the engine timer aims at, once armed. The look-ahead
    /// list reads it (ADR `the-owner-looks-ahead`), and so does the kind
    /// of the next wake in a hook answer.
    #[must_use]
    pub fn armed_at(&self) -> Option<(Timestamp, Kind)> {
        self.armed.map(|armed| (armed.at, armed.kind))
    }

    /// Whether the daemon must read the tick count before the next
    /// [`arm`](Self::arm): the armed wake has passed, or nothing is armed
    /// and the plan holds a wake. Without the count of a first arm, each
    /// earlier tick of the assistant would read as the tick of that arm.
    #[must_use]
    pub fn needs_ticks(&self, now: Timestamp) -> bool {
        self.armed
            .map_or_else(|| self.plans_a_wake(), |armed| armed.at <= now)
    }

    /// Whether the plan holds any wake.
    const fn plans_a_wake(&self) -> bool {
        #[cfg(feature = "heartbeat")]
        if self.beat.is_some() {
            return true;
        }
        #[cfg(feature = "reflection")]
        if self.reflect.is_some() {
            return true;
        }
        #[cfg(feature = "followups")]
        if self.followup.is_some() {
            return true;
        }
        self.brief.is_some()
    }

    /// The arm of the next wake, when the engine timer needs one. `ticks`
    /// is the tick count of the assistant.
    ///
    /// - With nothing armed, it arms the first wake after `now`.
    /// - Before the armed wake, it arms nothing, unless another wake
    ///   replaced it.
    /// - After the wake, it arms the next one once the tick ran, or once
    ///   [`GRACE`] passed. So a wake that passes while the daemon is busy
    ///   still runs one tick, not one per missed wake.
    ///
    /// A brief slot wins a tie with a heartbeat.
    pub fn arm(&mut self, now: Timestamp, ticks: u64) -> Option<Arm> {
        if let Some(armed) = self.armed {
            let ran = ticks > armed.ticks;
            // The engine takes a new arm after the open tick. The kind of the
            // open tick must hold until then, so nothing replaces a due wake.
            let waits = if now < armed.at {
                !self.replaced
            } else {
                !ran && now < armed.since + GRACE
            };
            if waits {
                return self.rezoned(armed, now);
            }
        }
        // Before the armed wake, the daemon reads no count. No tick ran since
        // that arm, so its count holds.
        let ticks = self.armed.map_or(ticks, |armed| armed.ticks.max(ticks));
        // A reflection comes as soon as the engine allows. Its arm names that
        // time, so the daemon reads no state before the tick can run.
        #[cfg(any(feature = "reflection", feature = "followups"))]
        let soonest =
            now + jiff::SignedDuration::from_secs(MIN_CUSTOM_HEARTBEAT_SECS.cast_signed());
        #[cfg(feature = "reflection")]
        let reflect = self.reflect.as_ref().map(|_| (soonest, Kind::Reflection));
        #[cfg(not(feature = "reflection"))]
        let reflect = None;
        #[cfg(feature = "followups")]
        let followup = self.followup.map(|at| (at.max(soonest), Kind::Followup));
        #[cfg(not(feature = "followups"))]
        let followup = None;
        let brief = self
            .brief
            .as_ref()
            .and_then(|brief| Some((next_fire_after(&brief.schedule, now)?, Kind::Brief)));
        #[cfg(feature = "heartbeat")]
        let beat = self
            .beat
            .as_ref()
            .and_then(|beat| Some((beat.next(now)?, Kind::Heartbeat)));
        #[cfg(not(feature = "heartbeat"))]
        let beat = None;
        // The earliest wins, and a brief wins a tie with a heartbeat.
        let next = [reflect, followup, brief, beat]
            .into_iter()
            .flatten()
            .reduce(|first, other| if other.0 < first.0 { other } else { first });
        self.replaced = false;
        let Some((at, kind)) = next else {
            // A wake ran or the owner cancelled it, and the plan holds
            // nothing else: stop the timer once.
            return self.armed.take().map(|_| off(now));
        };
        self.armed = Some(Armed {
            at,
            kind,
            ticks,
            since: at,
            #[cfg(feature = "followups")]
            booked: self.followup.is_some(),
        });
        self.armed_kind.set(kind.delivered());
        Some(self.build(kind, at, now))
    }

    /// The arm of the wake of `kind` at `at`, sent at `now`.
    #[cfg_attr(
        not(any(feature = "clock", feature = "reflection")),
        expect(
            clippy::needless_pass_by_ref_mut,
            reason = "the clock and the reflection change the plan"
        )
    )]
    fn build(&mut self, kind: Kind, at: Timestamp, now: Timestamp) -> Arm {
        // This arm reads the zone that is set now.
        #[cfg(feature = "clock")]
        {
            self.rezone = false;
        }
        let every = interval(now, at);
        let (prefix, mut heartbeat) = match kind {
            Kind::Brief => {
                let prompt = self
                    .brief
                    .as_ref()
                    .map_or("", |brief| brief.prompt.as_str());
                (
                    String::from(BRIEF_KEY),
                    tick(prompt, every, self.grants.actions),
                )
            }
            #[cfg(feature = "heartbeat")]
            Kind::Heartbeat => {
                let prompt = self.beat.as_ref().map_or("", |beat| beat.prompt.as_str());
                (
                    String::from(HEARTBEAT_KEY),
                    unhurried(
                        tick(prompt, every, self.grants.actions).precheck(),
                        self.unattended,
                    ),
                )
            }
            #[cfg(feature = "followups")]
            Kind::Followup => (
                String::from(FOLLOWUP_KEY),
                tick(
                    &marked(FOLLOWUP_MARK, FOLLOWUP_PROMPT),
                    every,
                    self.grants.actions,
                )
                // An undo can take back a wake that is due (issue #688).
                .precheck(),
            ),
            #[cfg(feature = "reflection")]
            Kind::Reflection => {
                let (pass, prompt) = self.reflect.take().unwrap_or_default();
                let beat = tick(&marked(REFLECT_MARK, &prompt), every, self.grants.actions);
                // The precheck runs it only while its pass is pending.
                (
                    format!("{REFLECT_KEY}{pass}@"),
                    unhurried(beat.precheck(), self.unattended),
                )
            }
        };
        // A tick writes the memory blocks only when it keeps its progress
        // notes, or when it is a clean-up.
        #[cfg(feature = "reflection")]
        let cleans = kind == Kind::Reflection && std::mem::take(&mut self.reflect_writes);
        #[cfg(not(feature = "reflection"))]
        let cleans = false;
        heartbeat.allow_memory_writes = self.grants.keep_notes || cleans;
        // The tick reads the time of its wake after its mark (ADR 0065).
        // The time is in the key already, so the stamp keeps one key per
        // wake.
        #[cfg(feature = "clock")]
        let heartbeat = {
            let mut heartbeat = heartbeat;
            if let Some(zone) = &self.zone {
                heartbeat.prompt = crate::clock::stamped_tick(&heartbeat.prompt, at, zone);
            }
            heartbeat
        };
        Arm::keyed(&prefix, at, HeartbeatSetting::Custom { heartbeat })
    }
}

/// The time from `now` to `at`, in whole seconds, rounded up. The engine
/// refuses an interval under [`MIN_CUSTOM_HEARTBEAT_SECS`], so a wake that
/// close runs that much late.
fn interval(now: Timestamp, at: Timestamp) -> Duration {
    let millis = u64::try_from(at.duration_since(now).as_millis()).unwrap_or(0);
    Duration::from_secs(millis.div_ceil(1_000).max(MIN_CUSTOM_HEARTBEAT_SECS))
}

/// The precheck of a tick.
///
/// - A heartbeat runs only when a goal is due, or, with `research`, when an
///   idea is open. With no store of goals and ideas, every heartbeat runs.
/// - A reflection runs only while its pass is pending, and it takes the
///   pass. So an engine timer that keeps the reflection setting by mistake
///   costs no model call after the first tick.
/// - A follow-up runs only while a booked wake up to its time waits. The
///   owner can take a due wake back, and its arm stays, because its tick may
///   be open (issue #688).
/// - A brief always runs.
#[cfg(any(feature = "heartbeat", feature = "reflection", feature = "followups"))]
#[derive(Debug)]
pub struct Due {
    /// The goals and ideas, when they are on.
    #[cfg(feature = "heartbeat")]
    pub plans: Option<Arc<SqliteStores>>,
    /// Research open ideas when no goal is due.
    #[cfg(feature = "heartbeat")]
    pub research: bool,
    /// The booked wakes. With no store, every follow-up runs.
    #[cfg(feature = "followups")]
    pub wakes: Option<Arc<SqliteStores>>,
    /// The time of the wake that the timer runs.
    #[cfg(feature = "followups")]
    pub tick_time: Arc<TickTime>,
    /// Where the decision goes, for the tick log.
    #[cfg(any(feature = "heartbeat", feature = "followups"))]
    pub verdict: Arc<Verdict>,
    /// The pass that waits for its reflection.
    #[cfg(feature = "reflection")]
    pub pass: Arc<PendingPass>,
}

#[cfg(feature = "heartbeat")]
impl Due {
    fn worth_it(&self, now_ms: i64) -> bool {
        let Some(plans) = &self.plans else {
            return true;
        };
        plans.heartbeat_has_work(now_ms, self.research)
    }
}

#[cfg(any(feature = "heartbeat", feature = "reflection", feature = "followups"))]
impl Precheck for Due {
    fn should_run<'a>(&'a self, task: &'a HeartbeatTask) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            #[cfg(feature = "reflection")]
            if task.prompt.starts_with(REFLECT_MARK) {
                let pass = self.pass.take();
                if pass.is_none() {
                    tracing::warn!(
                        "a reflection tick came with no pass pending: the engine timer \
                         holds a reflection setting that it should not, so the tick is skipped"
                    );
                }
                return pass.is_some();
            }
            #[cfg(feature = "heartbeat")]
            if task.prompt.starts_with(HEARTBEAT_MARK) {
                let run = self.worth_it(Timestamp::now().as_millisecond());
                self.verdict.set(run);
                return run;
            }
            #[cfg(feature = "followups")]
            if task.prompt.starts_with(FOLLOWUP_MARK) {
                let run = self
                    .wakes
                    .as_ref()
                    .is_none_or(|wakes| wakes.wake_waits(self.tick_time.get()));
                self.verdict.set(run);
                return run;
            }
            true
        })
    }
}

#[cfg(test)]
pub mod tests {
    use littleguy_core::QuietHours;
    use littleguy_core::config::{
        DEFAULT_BRIEF_PROMPT, DEFAULT_BRIEF_SCHEDULE, DEFAULT_HEARTBEAT_PROMPT, HeartbeatDelivery,
    };

    use super::*;

    /// The tools that one tool per family replaced (ADR
    /// `one-tool-per-family`). The goal and idea tools live on as actions
    /// of `plan`, so their names may still show.
    pub const RETIRED_TOOLS: [&str; 10] = [
        "wake_me",
        "cancel_wake",
        "read_skill_draft",
        "recent_runs",
        "failed_attempts",
        "recent_wakes",
        "web_fetch_stats",
        "write_note",
        "delete_note",
        "list_notes",
    ];

    #[test]
    fn no_prompt_names_a_retired_tool_or_a_bare_plan_action() {
        let prompts = [DEFAULT_HEARTBEAT_PROMPT, DEFAULT_BRIEF_PROMPT];
        #[cfg(feature = "followups")]
        let prompts = [prompts.as_slice(), &[FOLLOWUP_PROMPT]].concat();
        #[cfg(feature = "reflection")]
        let prompts = [prompts.as_slice(), &[REFLECT_PROMPT, reflect_prompt(true)]].concat();
        for prompt in prompts {
            for retired in RETIRED_TOOLS {
                assert!(!prompt.contains(retired), "{retired} in {prompt}");
            }
            // An action of `plan` is named as one, so the model calls `plan`.
            for action in [
                "add_idea",
                "research_idea",
                "conclude_idea",
                "goal_progress",
            ] {
                for (at, _) in prompt.match_indices(action) {
                    let before = &prompt[..at];
                    assert!(
                        before.ends_with("plan action ") || before.ends_with("action "),
                        "{action} is not named as an action of plan in {prompt}"
                    );
                }
            }
        }
    }

    fn brief(schedule: &str, timezone: &str) -> BriefConfig {
        BriefConfig {
            schedule: String::from(schedule),
            timezone: String::from(timezone),
            prompt: String::from(DEFAULT_BRIEF_PROMPT),
            to: None,
        }
    }

    fn beat(every_minutes: u32, quiet: Option<(u16, u16)>) -> HeartbeatConfig {
        HeartbeatConfig {
            every_minutes,
            quiet: quiet.map(|(start, end)| QuietHours { start, end }),
            timezone: String::from("UTC"),
            research: true,
            deliver: HeartbeatDelivery::Web,
            prompt: String::from(DEFAULT_HEARTBEAT_PROMPT),
        }
    }

    fn at(text: &str) -> Timestamp {
        text.parse::<Timestamp>().unwrap()
    }

    fn plan(brief: Option<&BriefConfig>, beat: Option<&HeartbeatConfig>, now: Timestamp) -> Wake {
        Wake::new(brief, beat, Arc::<ArmedKind>::default(), now)
            .unwrap()
            .unwrap()
    }

    fn set(arm: &Arm) -> &AgentHeartbeat {
        match &arm.op {
            AgentOp::Control(Control::SetHeartbeat {
                setting: HeartbeatSetting::Custom { heartbeat },
            }) => heartbeat,
            other => panic!("not a heartbeat: {other:?}"),
        }
    }

    /// The part of a key that names the wake, less the digest of what the
    /// arm sets.
    fn base(key: &str) -> &str {
        key.split_once('#').map_or(key, |(wake, _)| wake)
    }

    #[cfg(feature = "clock")]
    #[test]
    fn a_tick_reads_the_local_time_of_its_wake_after_its_mark() {
        let now = at("2026-11-06T08:00:00Z");
        let mut wake = plan(
            Some(&brief(DEFAULT_BRIEF_SCHEDULE, "Europe/London")),
            None,
            now,
        );
        // UTC until the daemon sets the zone of the owner.
        let utc = wake.clone().arm(now, 0).unwrap();
        assert!(
            set(&utc)
                .prompt
                .contains("\n[littleguy clock] Monday 2026-11-09 07:30 UTC, UTC+00:00 (UTC)\n")
        );
        wake.set_zone(Some(crate::clock::zone("America/New_York")));
        let arm = wake.arm(now, 0).unwrap();
        let prompt = &set(&arm).prompt;
        assert!(is_tick(prompt));
        assert!(prompt.starts_with(&format!(
            "{BRIEF_MARK}\n[littleguy clock] Monday 2026-11-09 02:30 EST, UTC-05:00 \
             (America/New_York)\n"
        )));
        // One wake keeps one key, whatever the zone.
        assert_eq!(base(&arm.key), base(&utc.key));
        // A new zone before the wake sends the same wake again, at the same
        // time, with the new line and a new key.
        wake.set_zone(Some(crate::clock::zone("Asia/Kolkata")));
        let again = wake.arm(at("2026-11-08T00:00:00Z"), 0).unwrap();
        assert_eq!(base(&again.key), base(&arm.key));
        assert_ne!(again.key, arm.key);
        assert!(set(&again).prompt.contains("Monday 2026-11-09 13:00 IST"));
        assert_eq!(
            wake.armed_at(),
            Some((at("2026-11-09T07:30:00Z"), Kind::Brief))
        );
        // The same zone again changes nothing.
        wake.set_zone(Some(crate::clock::zone("Asia/Kolkata")));
        assert_eq!(wake.arm(at("2026-11-08T00:00:01Z"), 0), None);
        // Turning the clock off takes the line off the waiting wake.
        wake.set_zone(None);
        let bare = wake.arm(at("2026-11-08T00:00:02Z"), 0).unwrap();
        assert!(!set(&bare).prompt.contains("[littleguy clock]"));
        // With the clock off, the tick has no clock line.
        let mut off = plan(
            Some(&brief(DEFAULT_BRIEF_SCHEDULE, "Europe/London")),
            None,
            now,
        );
        off.set_zone(None);
        let arm = off.arm(now, 0).unwrap();
        assert!(!set(&arm).prompt.contains("[littleguy clock]"));
    }

    #[test]
    fn nothing_to_plan_is_no_plan() {
        let flag = Arc::<ArmedKind>::default();
        assert!(
            Wake::new(None, None, flag, Timestamp::now())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn the_brief_skips_the_weekend() {
        // Friday 6 Nov 2026, after 07:30 in London (UTC in winter).
        let now = at("2026-11-06T08:00:00Z");
        let mut wake = plan(
            Some(&brief(DEFAULT_BRIEF_SCHEDULE, "Europe/London")),
            None,
            now,
        );
        let arm = wake.arm(now, 0).unwrap();
        assert_eq!(base(&arm.key), "brief:2026-11-09T07:30:00+00:00");
        assert_eq!(
            wake.armed_at(),
            Some((at("2026-11-09T07:30:00Z"), Kind::Brief))
        );
        // From Friday 08:00 to Monday 07:30.
        assert_eq!(set(&arm).every_secs, (2 * 24 + 23) * 3600 + 30 * 60);
        assert!(!set(&arm).precheck, "a brief always runs");
        assert!(set(&arm).prompt.starts_with(BRIEF_MARK));
        assert!(!wake.needs_ticks(at("2026-11-09T07:29:59Z")));
        assert_eq!(wake.arm(at("2026-11-09T07:29:59Z"), 0), None);
    }

    #[test]
    fn the_next_wake_waits_for_the_tick_or_the_grace() {
        let start = at("2026-11-01T09:00:00Z");
        let mut wake = plan(Some(&brief("0 8 * * *", "UTC")), None, start);
        assert!(wake.arm(start, 3).is_some());
        let after = at("2026-11-02T08:00:01Z");
        assert!(wake.needs_ticks(after));
        assert_eq!(wake.arm(after, 3), None, "the tick has not run yet");
        let arm = wake.arm(after, 4).unwrap();
        assert_eq!(base(&arm.key), "brief:2026-11-03T08:00:00+00:00");
        assert_eq!(set(&arm).every_secs, 24 * 3600 - 1);
        // Three slots pass with no tick. One arm aims at the next slot.
        let late = at("2026-11-06T09:00:00Z");
        let arm = wake.arm(late, 4).unwrap();
        assert_eq!(base(&arm.key), "brief:2026-11-07T08:00:00+00:00");
        assert_eq!(wake.arm(late, 4), None);
    }

    #[cfg(feature = "heartbeat")]
    #[test]
    fn a_heartbeat_asks_the_precheck_and_beats_from_its_last_arm() {
        let now = at("2026-11-14T12:00:00Z");
        let flag = Arc::<ArmedKind>::default();
        flag.set(TickKind::Brief);
        let mut wake = Wake::new(None, Some(&beat(30, None)), Arc::clone(&flag), now)
            .unwrap()
            .unwrap();
        let arm = wake.arm(now, 0).unwrap();
        assert_eq!(base(&arm.key), "heartbeat:2026-11-14T12:30:00+00:00");
        assert_eq!(set(&arm).every_secs, 30 * 60);
        assert!(set(&arm).precheck);
        assert!(!set(&arm).allow_actions, "a tick stays read-only");
        assert!(
            !set(&arm).allow_memory_writes,
            "a tick writes no memory with no notes to keep"
        );
        assert!(set(&arm).prompt.starts_with(HEARTBEAT_MARK));
        assert_eq!(
            flag.get(),
            TickKind::Heartbeat,
            "a heartbeat is not a brief"
        );
        // The tick ran a little late. The next beat counts from the arm.
        let arm = wake.arm(at("2026-11-14T12:31:00Z"), 1).unwrap();
        assert_eq!(base(&arm.key), "heartbeat:2026-11-14T13:01:00+00:00");
    }

    #[cfg(feature = "heartbeat")]
    #[test]
    fn the_brief_wins_when_it_comes_first_and_sets_the_kind() {
        let now = at("2026-11-02T07:00:00Z");
        let flag = Arc::<ArmedKind>::default();
        let mut wake = Wake::new(
            Some(&brief("30 7 * * *", "UTC")),
            Some(&beat(60, None)),
            Arc::clone(&flag),
            now,
        )
        .unwrap()
        .unwrap();
        let arm = wake.arm(now, 0).unwrap();
        assert_eq!(base(&arm.key), "brief:2026-11-02T07:30:00+00:00");
        assert_eq!(flag.get(), TickKind::Brief);
        // A new process reads the same kind from the setting that the
        // engine holds.
        assert_eq!(held_kind(arm.setting().unwrap()), TickKind::Brief);
        assert_eq!(planned_kind(arm.setting().unwrap()), Some(Kind::Brief));
        // After the brief, the heartbeat is next.
        let arm = wake.arm(at("2026-11-02T07:30:05Z"), 1).unwrap();
        assert_eq!(base(&arm.key), "heartbeat:2026-11-02T08:30:05+00:00");
        assert_eq!(flag.get(), TickKind::Heartbeat);
        assert_eq!(held_kind(arm.setting().unwrap()), TickKind::Heartbeat);
        assert_eq!(planned_kind(arm.setting().unwrap()), Some(Kind::Heartbeat));
        assert_eq!(held_kind(&HeartbeatSetting::Off), TickKind::Other);
        assert_eq!(planned_kind(&HeartbeatSetting::Off), None);
    }

    #[cfg(feature = "heartbeat")]
    #[test]
    fn the_heartbeat_goes_by_batch_and_the_brief_stays_live() {
        let now = at("2026-11-02T07:00:00Z");
        let mut wake = plan(
            Some(&brief("30 7 * * *", "UTC")),
            Some(&beat(60, None)),
            now,
        );
        wake.set_unattended(Some(crate::batch::BATCH_MODEL));
        let arm = wake.arm(now, 0).unwrap();
        assert_eq!(base(&arm.key), "brief:2026-11-02T07:30:00+00:00");
        assert_eq!(set(&arm).model, None, "the owner set the time of the brief");
        let arm = wake.arm(at("2026-11-02T07:30:05Z"), 1).unwrap();
        assert_eq!(base(&arm.key), "heartbeat:2026-11-02T08:30:05+00:00");
        assert_eq!(set(&arm).model.as_deref(), Some(crate::batch::BATCH_MODEL));
        // Without batches, the heartbeat runs on the live model.
        let mut live = plan(None, Some(&beat(60, None)), now);
        assert_eq!(set(&live.arm(now, 0).unwrap()).model, None);
    }

    #[cfg(feature = "heartbeat")]
    #[test]
    fn quiet_hours_push_a_beat_to_their_end() {
        let quiet = beat(60, Some((22 * 60, 8 * 60)));
        let mut wake = plan(None, Some(&quiet), at("2026-11-14T21:30:00Z"));
        // 22:30 is quiet, so the beat waits until 08:00.
        let arm = wake.arm(at("2026-11-14T21:30:00Z"), 0).unwrap();
        assert_eq!(base(&arm.key), "heartbeat:2026-11-15T08:00:00+00:00");
        // 20:00 to 21:00 is outside the window.
        let mut wake = plan(None, Some(&quiet), at("2026-11-14T20:00:00Z"));
        let arm = wake.arm(at("2026-11-14T20:00:00Z"), 0).unwrap();
        assert_eq!(base(&arm.key), "heartbeat:2026-11-14T21:00:00+00:00");
        // A window inside one day: 12:00 to 13:00.
        let lunch = beat(60, Some((12 * 60, 13 * 60)));
        let mut wake = plan(None, Some(&lunch), at("2026-11-14T11:30:00Z"));
        let arm = wake.arm(at("2026-11-14T11:30:00Z"), 0).unwrap();
        assert_eq!(base(&arm.key), "heartbeat:2026-11-14T13:00:00+00:00");
    }

    #[test]
    fn a_close_wake_waits_the_engine_minimum() {
        let now = at("2026-11-02T07:59:30Z");
        let mut wake = plan(Some(&brief("0 8 * * *", "UTC")), None, now);
        let arm = wake.arm(now, 0).unwrap();
        assert_eq!(set(&arm).every_secs, MIN_CUSTOM_HEARTBEAT_SECS);
    }

    #[test]
    fn a_bad_schedule_or_zone_is_refused() {
        let now = at("2026-11-09T00:00:00Z");
        let flag = || Arc::<ArmedKind>::default();
        let error = Wake::new(
            Some(&brief("30 7 * * *", "Mars/Olympus")),
            None,
            flag(),
            now,
        )
        .unwrap_err();
        assert!(error.to_string().contains("brief.schedule"));
        assert!(Wake::new(Some(&brief("99 7 * * *", "UTC")), None, flag(), now).is_err());
    }

    #[cfg(feature = "heartbeat")]
    #[test]
    fn a_bad_heartbeat_zone_is_refused() {
        let now = at("2026-11-09T00:00:00Z");
        let flag = || Arc::<ArmedKind>::default();
        let mut martian = beat(60, Some((60, 120)));
        martian.timezone = String::from("Mars/Olympus");
        let error = Wake::new(None, Some(&martian), flag(), now).unwrap_err();
        assert!(error.to_string().contains("heartbeat.timezone"));
    }

    #[cfg(feature = "reflection")]
    #[test]
    fn a_reflection_goes_by_batch() {
        let now = at("2026-11-14T03:05:00Z");
        let mut wake = Wake::idle(Arc::<ArmedKind>::default());
        wake.set_unattended(Some(crate::batch::BATCH_MODEL));
        wake.reflect("pass-7", "Two facts.", &PendingPass::default());
        let arm = wake.arm(now, 0).unwrap();
        assert!(arm.key.starts_with("reflect:pass-7@"));
        assert_eq!(set(&arm).model.as_deref(), Some(crate::batch::BATCH_MODEL));
    }

    #[test]
    fn a_tick_writes_the_memory_only_when_it_keeps_its_notes() {
        let now = at("2026-11-14T06:00:00Z");
        let mut wake = Wake::new(
            Some(&brief("0 7 * * *", "UTC")),
            None,
            Arc::<ArmedKind>::default(),
            now,
        )
        .unwrap()
        .unwrap();
        assert!(!set(&wake.arm(now, 0).unwrap()).allow_memory_writes);
        wake.set_keep_notes(true);
        wake.forget_arm();
        assert!(set(&wake.arm(now, 0).unwrap()).allow_memory_writes);
    }

    #[cfg(feature = "reflection")]
    #[test]
    fn only_a_clean_up_arm_writes_the_memory_blocks() {
        let now = at("2026-11-14T03:05:00Z");
        let mut wake = Wake::idle(Arc::<ArmedKind>::default());
        wake.reflect("pass-7", "Two facts.", &PendingPass::default());
        assert!(!set(&wake.arm(now, 0).unwrap()).allow_memory_writes);
        wake.reflect_with("pass-8", "Make room.", &PendingPass::default(), true);
        let arm = wake.arm(now, 1).unwrap();
        assert!(set(&arm).allow_memory_writes);
        // The flag goes with its arm. The next plan starts without it.
        wake.reflect("pass-10", "No facts.", &PendingPass::default());
        assert!(!set(&wake.arm(now, 2).unwrap()).allow_memory_writes);
        // With progress notes, a reflection keeps them (ADR 0043).
        wake.set_keep_notes(true);
        wake.reflect("pass-9", "One fact.", &PendingPass::default());
        assert!(set(&wake.arm(now, 3).unwrap()).allow_memory_writes);
    }

    #[cfg(feature = "reflection")]
    #[test]
    fn a_reflection_comes_first_runs_once_and_the_timer_stops_after_it() {
        let now = at("2026-11-14T03:05:00Z");
        let flag = Arc::<ArmedKind>::default();
        flag.set(TickKind::Brief);
        let mut wake = Wake::idle(Arc::clone(&flag));
        let pending = PendingPass::default();
        assert_eq!(wake.arm(now, 0), None, "nothing planned, nothing armed");
        wake.reflect("pass-7", "Two facts.", &pending);
        assert_eq!(
            wake.pending_reflection(),
            Some((String::from("pass-7"), String::from("Two facts.")))
        );
        assert_eq!(pending.get().as_deref(), Some("pass-7"));
        let arm = wake.arm(now, 0).unwrap();
        assert_eq!(wake.pending_reflection(), None);
        assert_eq!(
            pending.get().as_deref(),
            Some("pass-7"),
            "the pass waits for its tick, not for its arm"
        );
        assert_eq!(base(&arm.key), "reflect:pass-7@2026-11-14T03:06:00+00:00");
        assert_eq!(set(&arm).every_secs, MIN_CUSTOM_HEARTBEAT_SECS);
        assert!(
            set(&arm).precheck,
            "a reflection asks whether its pass waits"
        );
        assert!(set(&arm).prompt.starts_with(REFLECT_MARK));
        assert_eq!(flag.get(), TickKind::Other, "a reflection is not a brief");
        assert!(!wake.needs_ticks(at("2026-11-14T03:05:59Z")));
        // The tick ran. Nothing else is planned, so the timer stops, once.
        let later = at("2026-11-14T03:06:01Z");
        let stop = wake.arm(later, 1).unwrap();
        assert!(stop.key.starts_with(OFF_KEY));
        assert_eq!(wake.arm(later, 1), None);
    }

    #[cfg(all(feature = "heartbeat", feature = "reflection"))]
    #[test]
    fn a_reflection_goes_before_an_armed_heartbeat_which_comes_back() {
        let now = at("2026-11-14T03:00:00Z");
        let mut wake = plan(None, Some(&beat(60, None)), now);
        assert!(wake.arm(now, 0).unwrap().key.starts_with(HEARTBEAT_KEY));
        wake.reflect("p", "A fact.", &PendingPass::default());
        let soon = at("2026-11-14T03:05:00Z");
        assert!(wake.arm(soon, 0).unwrap().key.starts_with("reflect:p@"));
        let arm = wake.arm(at("2026-11-14T03:06:01Z"), 1).unwrap();
        assert_eq!(base(&arm.key), "heartbeat:2026-11-14T04:06:01+00:00");
    }

    /// The nightly pass ends in quiet hours, on top of the heartbeat that
    /// waits for the end of the window. The arm after the reflection aims
    /// at the same heartbeat, with the same key as its first arm. The
    /// daemon sees the engine drop it while the reflection setting holds,
    /// and the arm goes out again under a key that names that setting.
    #[cfg(all(feature = "heartbeat", feature = "reflection"))]
    #[test]
    fn the_heartbeat_after_a_reflection_in_quiet_hours_goes_out_again() {
        let quiet = beat(60, Some((22 * 60, 8 * 60)));
        let night = at("2026-11-21T02:30:00Z");
        let mut wake = plan(None, Some(&quiet), night);
        let first = wake.arm(night, 0).unwrap();
        assert_eq!(base(&first.key), "heartbeat:2026-11-21T08:00:00+00:00");

        let pending = PendingPass::default();
        wake.reflect("pass-1", "A fact.", &pending);
        let pass_end = at("2026-11-21T03:00:00Z");
        let reflection = wake.arm(pass_end, 0).unwrap();
        assert!(set(&reflection).prompt.starts_with(REFLECT_MARK));
        // The reflection tick ran, so the next arm comes.
        let next = wake.arm(at("2026-11-21T03:01:30Z"), 1).unwrap();
        assert!(set(&next).prompt.starts_with(HEARTBEAT_MARK));
        assert_eq!(next.key, first.key, "the same wake and the same setting");

        // The engine holds the reflection, not what the arm sets.
        let held = reflection.setting().unwrap();
        assert!(!next.holds(held));
        let again = next.over(held);
        assert_ne!(again.key, first.key);
        assert!(again.key.starts_with(&first.key));
        assert_eq!(again.op, next.op);
        assert_eq!(again, next.over(held), "a retry keeps its key");
        // Once applied, the engine holds what the arm sets.
        assert!(again.holds(next.setting().unwrap()));
    }

    #[cfg(feature = "heartbeat")]
    #[test]
    fn two_arms_at_one_wake_that_set_different_prompts_get_two_keys() {
        let now = at("2026-11-14T12:00:00Z");
        let mut first = beat(60, None);
        first.prompt = String::from("check in");
        let mut second = first.clone();
        second.prompt = String::from("look around");
        let a = plan(None, Some(&first), now).arm(now, 0).unwrap();
        let b = plan(None, Some(&second), now).arm(now, 0).unwrap();
        assert_eq!(base(&a.key), base(&b.key), "one wake");
        assert_ne!(a.key, b.key, "two settings");
        assert!(!a.holds(b.setting().unwrap()));
        // The same plan arms the same key, also in a new process.
        let again = plan(None, Some(&first), now).arm(now, 0).unwrap();
        assert_eq!(a.key, again.key);
        assert_eq!(
            a.key.len() - base(&a.key).len(),
            17,
            "a hash sign and 16 hex digits"
        );
    }

    #[test]
    fn the_key_leaves_the_interval_out_and_holds_ignores_narrowing() {
        let one = heartbeat("[littleguy brief]\nhi", Duration::from_secs(60));
        let mut other = one.clone();
        other.every_secs = 3600;
        let custom = |heartbeat: AgentHeartbeat| HeartbeatSetting::Custom { heartbeat };
        assert_eq!(digest(&custom(one.clone())), digest(&custom(other.clone())));
        // The engine narrows a custom heartbeat. The arm still holds.
        let arm = Arm::keyed(BRIEF_KEY, at("2026-11-14T00:00:00Z"), custom(one.clone()));
        other.max_steps = Some(8);
        assert!(arm.holds(&custom(other)));
        assert!(!arm.holds(&HeartbeatSetting::Off));
        assert!(!arm.holds(&HeartbeatSetting::Profile));
        let mut prechecked = one;
        prechecked.precheck = true;
        assert!(!arm.holds(&custom(prechecked)));
        let stop = off(at("2026-11-14T00:00:00Z"));
        assert!(stop.holds(&HeartbeatSetting::Off));
        assert_ne!(
            digest(&HeartbeatSetting::Off),
            digest(&HeartbeatSetting::Profile)
        );
    }

    #[test]
    fn a_forgotten_arm_arms_again() {
        let now = at("2026-11-02T07:00:00Z");
        let mut wake = plan(Some(&brief("0 8 * * *", "UTC")), None, now);
        let first = wake.arm(now, 0).unwrap();
        assert_eq!(wake.arm(now, 0), None);
        wake.forget_arm();
        assert_eq!(wake.arm(now, 0), Some(first));
    }

    #[cfg(feature = "reflection")]
    #[tokio::test]
    async fn a_reflection_runs_only_while_its_pass_is_pending() {
        let pending = Arc::new(PendingPass::default());
        let due = Due {
            #[cfg(feature = "heartbeat")]
            plans: None,
            #[cfg(feature = "heartbeat")]
            research: false,
            #[cfg(feature = "followups")]
            wakes: None,
            #[cfg(feature = "followups")]
            tick_time: Arc::default(),
            #[cfg(any(feature = "heartbeat", feature = "followups"))]
            verdict: Arc::default(),
            pass: Arc::clone(&pending),
        };
        let reflection = HeartbeatTask {
            prompt: marked(REFLECT_MARK, "Two facts."),
            ..HeartbeatTask::default()
        };
        assert!(
            !due.should_run(&reflection).await,
            "no pass waits, so no model call"
        );
        let mut wake = Wake::idle(Arc::default());
        wake.reflect("pass-7", "Two facts.", &pending);
        assert!(due.should_run(&reflection).await, "the pass waits");
        assert_eq!(pending.get(), None, "the tick took the pass");
        // An engine timer that keeps the reflection setting ticks again.
        assert!(
            !due.should_run(&reflection).await,
            "the same pass runs once"
        );
        // A brief never asks for a pass.
        let brief = HeartbeatTask {
            prompt: marked(BRIEF_MARK, "go"),
            ..HeartbeatTask::default()
        };
        assert!(due.should_run(&brief).await);
        pending.set("pass-8");
        assert_eq!(pending.take().as_deref(), Some("pass-8"));
        assert!(!due.should_run(&reflection).await, "a cleared pass");
    }

    #[cfg(feature = "heartbeat")]
    #[cfg(feature = "followups")]
    #[test]
    fn a_booked_wake_comes_before_the_heartbeat_and_reports_its_run() {
        let now = at("2026-11-14T12:00:00Z");
        let mut wake = plan(None, Some(&beat(60, None)), now);
        assert!(wake.arm(now, 0).unwrap().key.starts_with(HEARTBEAT_KEY));
        // A wake at 12:20 is sooner than the 13:00 beat, so it takes the arm.
        wake.set_followup(Some(at("2026-11-14T12:20:00Z")), now);
        let arm = wake.arm(now, 0).unwrap();
        assert_eq!(base(&arm.key), "followup:2026-11-14T12:20:00+00:00");
        assert!(set(&arm).prompt.starts_with(FOLLOWUP_MARK));
        assert!(
            set(&arm).prompt.ends_with(FOLLOWUP_PROMPT),
            "a fixed prompt"
        );
        assert!(set(&arm).precheck, "an undo can take it back");
        // The same wake again changes nothing.
        wake.set_followup(Some(at("2026-11-14T12:20:00Z")), now);
        assert_eq!(wake.arm(now, 0), None);

        let after = at("2026-11-14T12:20:30Z");
        assert_eq!(wake.ran(after, 0), None, "the tick has not run");
        assert_eq!(
            wake.ran(after, 1),
            Some((at("2026-11-14T12:20:00Z"), Kind::Followup, true))
        );
        // The daemon marks it done; no wake is left, so the beat is next.
        wake.set_followup(None, after);
        let arm = wake.arm(after, 1).unwrap();
        assert_eq!(base(&arm.key), "heartbeat:2026-11-14T13:20:30+00:00");
    }

    /// Issue #585: the plan of a new daemon takes the overdue wake of the
    /// engine, and waits for its tick from its own start.
    #[cfg(feature = "followups")]
    #[test]
    fn an_overdue_wake_of_an_earlier_daemon_is_waited_for() {
        let due = at("2026-11-14T00:00:00Z");
        let now = at("2026-11-14T08:00:00Z");
        let mut wake = Wake::idle(Arc::<ArmedKind>::default());
        wake.take_over(Kind::Followup, due, now, 4, true);
        wake.set_followup(Some(due), now);
        // The tick is open, also long after its time. Nothing arms.
        let open = now + jiff::SignedDuration::from_mins(59);
        assert_eq!(wake.arm(open, 4), None);
        assert_eq!(wake.ran(open, 4), None);
        assert_eq!(wake.ran(open, 5), Some((due, Kind::Followup, true)));
        // A tick that never comes holds the plan for the grace time only.
        let late = wake.clone().arm(now + GRACE, 4).unwrap();
        assert!(late.key.starts_with(FOLLOWUP_KEY), "{}", late.key);
        // The wake is done, so the timer stops.
        wake.set_followup(None, open);
        assert!(wake.arm(open, 5).unwrap().key.starts_with(OFF_KEY));
    }

    /// The arm of a brief may have held no booked wake, so its tick ends
    /// none after a restart. Its answer still goes out as a brief.
    #[cfg(any(feature = "followups", feature = "self-debug"))]
    #[test]
    fn an_overdue_brief_keeps_its_kind_and_ends_no_booked_wake() {
        let due = at("2026-11-14T07:30:00Z");
        let now = at("2026-11-14T08:00:00Z");
        let kind = Arc::<ArmedKind>::default();
        let mut wake = Wake::idle(Arc::clone(&kind));
        wake.take_over(Kind::Brief, due, now, 0, true);
        assert_eq!(kind.get(), TickKind::Brief);
        assert_eq!(wake.ran(now, 1), Some((due, Kind::Brief, false)));
    }

    #[test]
    fn only_a_passed_wake_of_a_plan_is_overdue() {
        let due = at("2026-11-14T07:30:00Z");
        let due_ms = Some(due.as_millisecond());
        let held = |prompt: &str| HeartbeatSetting::Custom {
            heartbeat: heartbeat(prompt, Duration::from_hours(1)),
        };
        let brief = held(&marked(BRIEF_MARK, "Morning."));
        assert_eq!(Wake::overdue(&brief, due_ms, due), Some((Kind::Brief, due)));
        let before = due - jiff::SignedDuration::from_secs(1);
        assert_eq!(Wake::overdue(&brief, due_ms, before), None);
        assert_eq!(Wake::overdue(&brief, None, due), None);
        assert_eq!(Wake::overdue(&held("Morning."), due_ms, due), None);
        assert_eq!(Wake::overdue(&HeartbeatSetting::Off, due_ms, due), None);
    }

    /// Issue #584: a reflection replaces a wake that waits, and never one
    /// whose tick is open. The kind of the open tick holds until it ends.
    #[cfg(feature = "reflection")]
    #[test]
    fn a_reflection_waits_for_the_open_tick_of_a_due_wake() {
        let now = at("2026-11-14T06:00:00Z");
        let kind = Arc::<ArmedKind>::default();
        let brief = brief("0 7 * * *", "UTC");
        let mut wake = Wake::new(Some(&brief), None, Arc::clone(&kind), now)
            .unwrap()
            .unwrap();
        assert!(wake.needs_ticks(now), "the first arm counts the old ticks");
        wake.arm(now, 4).unwrap();
        let mut early = wake.clone();

        let due = at("2026-11-14T07:00:01Z");
        wake.reflect("pass-1", "A fact.", &PendingPass::default());
        assert_eq!(wake.arm(due, 4), None, "the tick is open");
        assert_eq!(kind.get(), TickKind::Brief);
        assert!(wake.arm(due, 5).unwrap().key.starts_with(REFLECT_KEY));
        assert_eq!(kind.get(), TickKind::Other);

        // Before the slot, the reflection goes first. The daemon reads no
        // tick count then, so the count of the first arm holds.
        let before = at("2026-11-14T06:30:00Z");
        assert!(!early.needs_ticks(before));
        early.reflect("pass-1", "A fact.", &PendingPass::default());
        assert!(early.arm(before, 0).unwrap().key.starts_with(REFLECT_KEY));
        assert_eq!(early.arm(at("2026-11-14T06:31:01Z"), 4), None);
    }

    /// Issue #584: the plan after a reload takes over a due wake, and no
    /// other one.
    #[test]
    fn a_new_plan_keeps_only_a_due_wake_of_the_old_one() {
        let now = at("2026-11-14T06:00:00Z");
        let slot = at("2026-11-14T07:00:00Z");
        let mut old = plan(Some(&brief("0 7 * * *", "UTC")), None, now);
        old.arm(now, 4).unwrap();
        let next = || plan(Some(&brief("0 9 * * *", "UTC")), None, now);
        let mut early = next();
        early.keep_due(&old, slot - jiff::SignedDuration::from_secs(1));
        assert_eq!(early.armed_at(), None);
        let mut late = next();
        late.keep_due(&old, slot);
        assert_eq!(late.armed_at(), Some((slot, Kind::Brief)));
        assert_eq!(late.arm(slot, 4), None, "the tick is open");
        let arm = late.arm(slot, 5).unwrap();
        assert_eq!(base(&arm.key), "brief:2026-11-14T09:00:00+00:00");
    }

    /// Issue 237: a booked wake that the owner cancels, with nothing else in
    /// the plan, stops the timer. Before, the timer still fired at its time.
    #[cfg(feature = "followups")]
    #[test]
    fn a_dropped_wake_with_nothing_else_planned_stops_the_timer() {
        let now = at("2026-11-14T12:00:00Z");
        let mut wake = Wake::idle(Arc::<ArmedKind>::default());
        wake.set_followup(Some(at("2026-11-14T12:20:00Z")), now);
        assert!(wake.arm(now, 0).unwrap().key.starts_with(FOLLOWUP_KEY));
        let later = at("2026-11-14T12:05:00Z");
        wake.set_followup(None, later);
        let arm = wake.arm(later, 0).unwrap();
        assert!(arm.key.starts_with(OFF_KEY), "{}", arm.key);
        assert_eq!(wake.armed_at(), None);
        assert_eq!(wake.arm(later, 0), None, "the timer stops once");
    }

    /// A tick ends the booked wakes only when the plan held one at its arm.
    /// So a reload that changes `[tools] plans` during the tick ends no
    /// wake that did not run, and a wake that ran ends.
    #[cfg(all(feature = "followups", feature = "heartbeat"))]
    #[test]
    fn a_tick_ends_booked_wakes_only_when_its_arm_held_one() {
        let now = at("2026-11-14T12:00:00Z");
        let mut wake = plan(None, Some(&beat(60, None)), now);
        wake.arm(now, 0).unwrap();
        let after = at("2026-11-14T13:00:30Z");
        // Plans came on during the beat: a wake is due, but it did not run.
        wake.set_followup(Some(at("2026-11-14T12:50:00Z")), after);
        assert_eq!(
            wake.ran(after, 1),
            Some((at("2026-11-14T13:00:00Z"), Kind::Heartbeat, false))
        );
    }

    /// A sooner booked wake does not replace an armed reflection. The
    /// reflection comes at the soonest time, and the wake comes next.
    #[cfg(all(feature = "followups", feature = "reflection"))]
    #[test]
    fn a_due_wake_keeps_the_armed_reflection() {
        let now = at("2026-11-14T12:00:00Z");
        let pending = PendingPass::default();
        let mut wake = Wake::idle(Arc::<ArmedKind>::default());
        wake.reflect("pass-1", "Reflect.", &pending);
        let first = wake.arm(now, 0).unwrap();
        assert!(first.key.starts_with(REFLECT_KEY), "{}", first.key);
        wake.set_followup(Some(at("2026-11-14T11:00:00Z")), now);
        assert_eq!(wake.arm(now, 0), None, "the reflection stays armed");
        assert_eq!(
            wake.armed_at().map(|(_, kind)| kind),
            Some(Kind::Reflection)
        );
    }

    #[cfg(feature = "followups")]
    #[test]
    fn a_wake_due_now_waits_the_engine_minimum() {
        let now = at("2026-11-14T12:00:00Z");
        let mut wake = Wake::idle(Arc::<ArmedKind>::default());
        wake.set_followup(Some(now), now);
        let arm = wake.arm(now, 0).unwrap();
        assert_eq!(base(&arm.key), "followup:2026-11-14T12:01:00+00:00");
    }

    #[test]
    fn ticks_are_known_by_their_mark() {
        assert!(is_tick(&marked(FOLLOWUP_MARK, "x")));
        assert!(is_tick(&marked(REFLECT_MARK, "x")));
        assert!(is_tick(&marked(HEARTBEAT_MARK, "x")));
        assert!(is_tick(&marked(BRIEF_MARK, "x")));
        assert!(!is_tick("hello [littleguy heartbeat]"));
        assert_eq!(
            off(at("2026-11-14T00:00:00Z")).key,
            "wake-off:2026-11-14T00:00:00+00:00"
        );
    }

    #[cfg(not(feature = "heartbeat"))]
    #[test]
    fn a_build_without_the_heartbeat_refuses_one() {
        let error = Wake::new(
            None,
            Some(&beat(60, None)),
            Arc::default(),
            at("2026-11-14T00:00:00Z"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("`heartbeat` feature"));
    }

    #[cfg(feature = "heartbeat")]
    #[tokio::test]
    async fn the_precheck_runs_a_heartbeat_only_with_work_to_do() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let task = |prompt: &str| HeartbeatTask {
            prompt: prompt.to_owned(),
            ..HeartbeatTask::default()
        };
        let heartbeat = task(&marked(HEARTBEAT_MARK, "go"));
        let brief = task(&marked(BRIEF_MARK, "go"));
        let verdict = Arc::new(Verdict::default());
        let due = Due {
            plans: Some(Arc::clone(&stores)),
            research: true,
            #[cfg(feature = "followups")]
            wakes: None,
            #[cfg(feature = "followups")]
            tick_time: Arc::default(),
            verdict: Arc::clone(&verdict),
            #[cfg(feature = "reflection")]
            pass: Arc::default(),
        };
        assert!(!due.should_run(&heartbeat).await, "nothing to do");
        assert_eq!(verdict.take_skipped(), Some(true));
        assert_eq!(verdict.take_skipped(), None, "taken once");
        assert!(due.should_run(&brief).await, "a brief always runs");
        assert_eq!(
            verdict.take_skipped(),
            None,
            "a brief asks no precheck verdict"
        );
        assert!(
            Due {
                plans: None,
                research: true,
                #[cfg(feature = "followups")]
                wakes: None,
                #[cfg(feature = "followups")]
                tick_time: Arc::default(),
                verdict: Arc::default(),
                #[cfg(feature = "reflection")]
                pass: Arc::default(),
            }
            .should_run(&heartbeat)
            .await,
            "with plans off, the heartbeat runs"
        );

        stores.add_idea("i", "An idea", "b", 0).unwrap();
        assert!(due.should_run(&heartbeat).await, "an idea waits");
        assert_eq!(verdict.take_skipped(), Some(false));
        // An answered idea waits for nothing, so it wakes no tick.
        stores.conclude_idea("c", 1, "Answered.", 1).unwrap();
        assert!(!due.should_run(&heartbeat).await, "an answered idea");
        assert_eq!(verdict.take_skipped(), Some(true));
        assert!(stores.reopen_idea(1).unwrap());
        assert!(due.should_run(&heartbeat).await, "a reopened idea waits");
        assert_eq!(verdict.take_skipped(), Some(false));
        let quiet_research = Due {
            plans: Some(Arc::clone(&stores)),
            research: false,
            #[cfg(feature = "followups")]
            wakes: None,
            #[cfg(feature = "followups")]
            tick_time: Arc::default(),
            verdict: Arc::default(),
            #[cfg(feature = "reflection")]
            pass: Arc::default(),
        };
        assert!(!quiet_research.should_run(&heartbeat).await);
        let goal = stores
            .propose_goal("g", "G", "w", Some(60), None, 0)
            .unwrap();
        stores.accept_goal(goal, 0).unwrap();
        assert!(quiet_research.should_run(&heartbeat).await, "a goal is due");
    }

    /// Issue #688: a follow-up runs only while a wake up to its time waits.
    #[cfg(feature = "followups")]
    #[tokio::test]
    async fn the_precheck_runs_a_followup_only_with_a_wake_that_is_due() {
        const MINUTE: i64 = 60_000;
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let task = HeartbeatTask {
            prompt: marked(FOLLOWUP_MARK, FOLLOWUP_PROMPT),
            ..HeartbeatTask::default()
        };
        let time = Arc::new(TickTime::default());
        let verdict = Arc::new(Verdict::default());
        let due = |wakes: Option<&Arc<SqliteStores>>| Due {
            #[cfg(feature = "heartbeat")]
            plans: None,
            #[cfg(feature = "heartbeat")]
            research: false,
            wakes: wakes.cloned(),
            tick_time: Arc::clone(&time),
            verdict: Arc::clone(&verdict),
            #[cfg(feature = "reflection")]
            pass: Arc::default(),
        };
        let with = due(Some(&stores));
        let first = stores.add_wake("a", 5 * MINUTE, "x", 0).unwrap();
        stores.add_wake("b", 9 * MINUTE, "y", 0).unwrap();
        assert!(with.should_run(&task).await, "no time is known yet");
        time.set(5 * MINUTE);
        assert!(with.should_run(&task).await, "the first wake is due");
        assert_eq!(verdict.take_skipped(), Some(false));
        stores.undo_booking("a", first).unwrap();
        assert!(!with.should_run(&task).await, "the next is not due");
        assert_eq!(verdict.take_skipped(), Some(true));
        time.set(9 * MINUTE);
        assert!(with.should_run(&task).await, "the next is due");
        stores.finish_wakes(9 * MINUTE).unwrap();
        assert!(!with.should_run(&task).await, "no wake waits");
        assert!(due(None).should_run(&task).await, "no store says no");
    }
}
