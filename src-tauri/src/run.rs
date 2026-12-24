//! A guided test run: every listed device in turn, advancing when one is fully tested (or
//! skipped), with a result per device at the end.

use input_tester_core::device::{DeviceId, DeviceKind};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    pub id: DeviceId,
    pub name: String,
    pub kind: DeviceKind,
    pub done: usize,
    pub total: usize,
    pub skipped: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunView {
    /// Zero-based position of the device under test.
    pub index: usize,
    pub count: usize,
    pub results: Vec<RunResult>,
    pub finished: bool,
}

#[derive(Debug, Clone)]
pub struct Run {
    queue: Vec<(DeviceId, String, DeviceKind)>,
    index: usize,
    results: Vec<RunResult>,
    /// An advance is already scheduled for the current device.
    advancing: bool,
}

/// Test order: keyboards first, then mice, then controllers.
fn rank(kind: DeviceKind) -> u8 {
    match kind {
        DeviceKind::Keyboard => 0,
        DeviceKind::Mouse => 1,
        DeviceKind::Gamepad => 2,
        DeviceKind::Wheel => 3,
        DeviceKind::Joystick => 4,
        _ => 5,
    }
}

impl Run {
    /// A run over `devices`, sorted into test order (stable within a kind).
    #[must_use]
    pub fn new(mut devices: Vec<(DeviceId, String, DeviceKind)>) -> Self {
        devices.sort_by_key(|(_, _, kind)| rank(*kind));
        Self {
            queue: devices,
            index: 0,
            results: Vec::new(),
            advancing: false,
        }
    }

    pub fn current(&self) -> Option<&DeviceId> {
        self.queue.get(self.index).map(|(id, _, _)| id)
    }

    pub fn is_finished(&self) -> bool {
        self.index >= self.queue.len()
    }

    /// Marks that an advance is scheduled; returns `false` if one already was.
    pub fn begin_advance(&mut self) -> bool {
        !std::mem::replace(&mut self.advancing, true)
    }

    /// Records the current device's result and moves on; returns the next device, if any.
    pub fn finish_current(
        &mut self,
        done: usize,
        total: usize,
        skipped: bool,
    ) -> Option<&DeviceId> {
        if let Some((id, name, kind)) = self.queue.get(self.index) {
            self.results.push(RunResult {
                id: id.clone(),
                name: name.clone(),
                kind: *kind,
                done,
                total,
                skipped,
            });
            self.index += 1;
        }
        self.advancing = false;
        self.current()
    }

    /// Ends the run early (exit combo, failsafe): the current device keeps its partial result.
    pub fn abort(&mut self, done: usize, total: usize) {
        if !self.is_finished() {
            self.finish_current(done, total, false);
            self.index = self.queue.len();
        }
    }

    pub fn view(&self) -> RunView {
        RunView {
            index: self.index.min(self.queue.len().saturating_sub(1)),
            count: self.queue.len(),
            results: self.results.clone(),
            finished: self.is_finished(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, kind: DeviceKind) -> (DeviceId, String, DeviceKind) {
        (DeviceId(id.to_owned()), id.to_owned(), kind)
    }

    #[test]
    fn runs_keyboards_then_mice_then_controllers() {
        let mut run = Run::new(vec![
            dev("pad", DeviceKind::Gamepad),
            dev("mouse", DeviceKind::Mouse),
            dev("kbd", DeviceKind::Keyboard),
        ]);
        assert_eq!(run.current().map(|d| d.0.as_str()), Some("kbd"));
        assert_eq!(
            run.finish_current(110, 110, false).map(|d| d.0.as_str()),
            Some("mouse")
        );
        assert_eq!(
            run.finish_current(2, 5, true).map(|d| d.0.as_str()),
            Some("pad")
        );
        assert!(run.finish_current(20, 20, false).is_none());
        assert!(run.is_finished());
        let v = run.view();
        assert_eq!(v.results.len(), 3);
        assert!(v.results[1].skipped && v.results[1].done == 2);
        assert!(v.finished);
    }

    #[test]
    fn only_one_advance_is_scheduled_at_a_time() {
        let mut run = Run::new(vec![
            dev("a", DeviceKind::Mouse),
            dev("b", DeviceKind::Mouse),
        ]);
        assert!(run.begin_advance());
        assert!(
            !run.begin_advance(),
            "a second completion event must not skip a device"
        );
        run.finish_current(5, 5, false);
        assert!(run.begin_advance(), "the next device can advance again");
    }

    #[test]
    fn abort_keeps_the_partial_result() {
        let mut run = Run::new(vec![
            dev("a", DeviceKind::Keyboard),
            dev("b", DeviceKind::Mouse),
        ]);
        run.abort(40, 110);
        assert!(run.is_finished());
        assert_eq!(run.view().results.len(), 1);
        assert_eq!(run.view().results[0].done, 40);
    }
}
