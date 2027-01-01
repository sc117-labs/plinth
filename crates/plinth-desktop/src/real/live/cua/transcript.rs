//! Final-transcript gate (issue 28): interim ASR text may seed a speculative plan, but
//! only the exact final transcript can start or change a Pilot task, and a speculative
//! plan is reused only when its source text is character-for-character equal to the final
//! text. There is no similarity score and no punctuation/digit/normalization.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandSource {
    Typed,
    VoiceFinal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanOrigin {
    /// Reused a speculative plan whose source text equals the final transcript exactly.
    ExactSpeculative,
    /// Planned fresh from the final transcript.
    Final,
}

#[derive(Clone, Debug, Default)]
pub struct TranscriptGate {
    final_text: Option<String>,
    interim_text: String,
    speculative: HashMap<String, String>,
    history: Vec<(bool, String)>,
}

impl TranscriptGate {
    pub fn new() -> Self { Self::default() }

    /// A partial ASR caption. It never starts or changes a task.
    pub fn on_interim(&mut self, text: &str) {
        self.interim_text = text.to_string();
        self.history.push((false, self.interim_text.clone()));
    }

    /// The committed transcript for this user command (typed input is already final).
    pub fn on_final(&mut self, text: &str) {
        self.final_text = Some(text.to_string());
        self.history.push((true, text.to_string()));
    }

    pub fn final_text(&self) -> Option<&str> { self.final_text.as_deref() }
    pub fn interim_text(&self) -> &str { &self.interim_text }
    pub fn history(&self) -> &[(bool, String)] { &self.history }

    /// Exact equality; no trimming, punctuation removal or numeric normalization.
    pub fn is_final(&self, text: &str) -> bool {
        self.final_text.as_deref() == Some(text)
    }

    /// Record a plan computed from a partial caption. Keyed by the exact source text so a
    /// newer near match can never hide an older exact match.
    pub fn remember_speculative(&mut self, source_text: &str, plan: &str) {
        self.speculative.insert(source_text.to_string(), plan.to_string());
    }

    pub fn clear_speculative(&mut self) { self.speculative.clear(); }

    /// Pick the plan for the current final transcript: exact speculative reuse or a fresh
    /// plan from the final text. Returns None when no final transcript exists yet.
    pub fn plan_for_final<F: FnOnce(&str) -> String>(&self, planner: F) -> Option<(String, PlanOrigin)> {
        let final_text = self.final_text.as_deref()?;
        if let Some(plan) = self.speculative.get(final_text) {
            return Some((plan.clone(), PlanOrigin::ExactSpeculative));
        }
        Some((planner(final_text), PlanOrigin::Final))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planner(text: &str) -> String {
        // Stand-in for a planner that types the order number found in the instruction.
        text.chars().filter(|c| c.is_ascii_digit() || ('\u{4e00}'..='\u{9fff}').contains(c)).collect()
    }

    #[test]
    fn final_near_match_never_reuses_the_interim_plan() {
        let mut g = TranscriptGate::new();
        let interim = "请输入订单编号123456";
        let final_ = "请输入订单编号123457";
        g.on_interim(interim);
        g.remember_speculative(interim, "type 123456");
        g.on_final(final_);
        let (plan, origin) = g.plan_for_final(|t| format!("type {}", planner(t))).unwrap();
        assert_eq!(origin, PlanOrigin::Final);
        assert_eq!(plan, "type 123457");
        assert!(!g.is_final(interim));
        assert!(g.is_final(final_));
    }

    #[test]
    fn exact_early_correction_reuses_plan_even_after_a_newer_near_match() {
        let mut g = TranscriptGate::new();
        g.on_interim("输入一二四");
        g.remember_speculative("输入一二四", "type 一二四");
        g.on_interim("输入一二五");
        g.remember_speculative("输入一二五", "type 一二五");
        g.on_final("输入一二四");
        let (plan, origin) = g.plan_for_final(|t| format!("type {}", t)).unwrap();
        assert_eq!(origin, PlanOrigin::ExactSpeculative);
        assert_eq!(plan, "type 一二四");
        // A different final still plans fresh.
        g.on_final("输入一二六");
        let (plan, origin) = g.plan_for_final(|t| format!("type {}", t)).unwrap();
        assert_eq!(origin, PlanOrigin::Final);
        assert_eq!(plan, "type 输入一二六");
    }

    #[test]
    fn decimals_punctuation_and_chinese_numerals_are_not_normalized_away() {
        for (partial, final_) in [
            ("金额12.5", "金额12.6"),
            ("下单，编号123", "下单编号123"),
            ("Order 12.5", "Order 12.6"),
            ("输入一二三", "输入一二四"),
        ] {
            let mut g = TranscriptGate::new();
            g.on_interim(partial);
            g.remember_speculative(partial, "STALE");
            g.on_final(final_);
            let (plan, origin) = g.plan_for_final(|t| format!("FRESH:{t}")).unwrap();
            assert_eq!(origin, PlanOrigin::Final, "{partial} -> {final_}");
            assert_eq!(plan, format!("FRESH:{final_}"));
        }
    }

    #[test]
    fn no_final_means_no_plan_and_interim_never_becomes_final() {
        let mut g = TranscriptGate::new();
        g.on_interim("点击发送");
        g.remember_speculative("点击发送", "STALE");
        assert!(g.plan_for_final(|_| "FRESH".into()).is_none());
        assert!(!g.is_final("点击发送"));
        assert_eq!(g.final_text(), None);
        assert_eq!(g.history().len(), 1);
    }
}
