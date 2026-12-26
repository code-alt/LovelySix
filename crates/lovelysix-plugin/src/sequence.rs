//! Saving and restoring the 64-step pattern.

use std::sync::Arc;

use lovelysix_dsp::seq::{Pattern, Step, CHORD, STEPS};
use nih_plug::params::persist::PersistentField;
use serde::{Deserialize, Serialize};

fn is_false(b: &bool) -> bool {
    !b
}

/// One step as stored in projects and presets.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StepData {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<u8>,
    #[serde(skip_serializing_if = "is_false")]
    pub tie: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub accent: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub rest: bool,
}

/// A whole pattern. Steps beyond the list are empty.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SequenceData {
    pub length: usize,
    pub steps: Vec<StepData>,
}

impl SequenceData {
    pub fn read(pattern: &Pattern) -> Self {
        let mut steps: Vec<StepData> = (0..STEPS)
            .map(|i| {
                let s = pattern.step(i);
                StepData {
                    notes: s.notes[..s.count].to_vec(),
                    tie: s.tie,
                    accent: s.accent,
                    rest: s.rest,
                }
            })
            .collect();
        while steps.last() == Some(&StepData::default()) {
            steps.pop();
        }
        Self {
            length: pattern.length(),
            steps,
        }
    }

    /// Writes the pattern in place, so the audio thread can keep playing it.
    pub fn write(&self, pattern: &Pattern) {
        for i in 0..STEPS {
            let mut step = Step::default();
            if let Some(s) = self.steps.get(i) {
                step.count = s.notes.len().min(CHORD);
                for (to, from) in step.notes.iter_mut().zip(&s.notes) {
                    *to = (*from).min(127);
                }
                (step.tie, step.accent, step.rest) = (s.tie, s.accent, s.rest);
            }
            pattern.set_step(i, step);
        }
        pattern.set_length(self.length);
        pattern.set_cursor(0);
    }
}

/// Lets the host save the live pattern with the project.
#[derive(Clone, Default)]
pub struct SequenceStore(pub Arc<Pattern>);

impl<'a> PersistentField<'a, SequenceData> for SequenceStore {
    fn set(&self, new: SequenceData) {
        new.write(&self.0);
    }

    fn map<F, R>(&self, f: F) -> R
    where
        F: Fn(&SequenceData) -> R,
    {
        f(&SequenceData::read(&self.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_round_trip() {
        let data = SequenceData {
            length: 12,
            steps: vec![
                StepData {
                    notes: vec![60, 64, 67],
                    tie: true,
                    ..Default::default()
                },
                StepData {
                    rest: true,
                    ..Default::default()
                },
                StepData {
                    notes: vec![72],
                    accent: true,
                    ..Default::default()
                },
            ],
        };
        let pattern = Pattern::default();
        data.write(&pattern);
        assert_eq!(SequenceData::read(&pattern), data);
        let json = serde_json::to_string(&data).unwrap();
        assert_eq!(serde_json::from_str::<SequenceData>(&json).unwrap(), data);
    }
}
