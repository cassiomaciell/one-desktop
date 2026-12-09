use std::collections::{HashMap, HashSet};

/// Snapshot of a single eligible top-level window on a monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowEntry {
    pub hwnd: isize,
    pub is_minimized: bool,
    pub is_maximized: bool,
    /// `true` for standard minimizable windows (`WS_MINIMIZEBOX`),
    /// `false` for frameless/non-minimizable popups that should be hidden via `SW_HIDE`.
    pub can_minimize: bool,
    /// Visible ancestor owner (`GW_OWNER`) of this window, if any.
    pub owner: Option<isize>,
}

/// How a window was hidden and should be restored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HideMethod {
    Minimize { was_maximized: bool },
    Hide { owner: Option<isize> },
}

/// Information required to minimize or hide a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HideEntry {
    pub hwnd: isize,
    pub can_minimize: bool,
}

/// Information required to restore a previously minimized or hidden window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreEntry {
    pub hwnd: isize,
    pub method: HideMethod,
}

/// Action returned by [`ToggleTracker::toggle_monitor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToggleAction {
    /// Nothing to minimize/hide and nothing eligible to restore.
    NoOp,
    /// Minimize or hide the listed windows (in top-to-bottom Z-order).
    MinimizeOrHide(Vec<HideEntry>),
    /// Restore the listed windows (in back-to-front Z-order so the last entry ends up on top).
    Restore(Vec<RestoreEntry>),
}

#[derive(Debug, Clone)]
struct MonitorSnapshot {
    /// Exact set of minimizable window handles present on this monitor when toggled
    /// (windows hidden via `SW_HIDE` are no longer returned by visible enumeration).
    minimizable_windows: HashSet<isize>,
    /// Windows that were visible prior to toggling, stored top-to-bottom (front-to-back).
    hidden_by_toggle: Vec<RestoreEntry>,
}

impl MonitorSnapshot {
    fn hidden_popup_entries(&self) -> Vec<RestoreEntry> {
        self.hidden_by_toggle
            .iter()
            .copied()
            .filter(|e| matches!(e.method, HideMethod::Hide { .. }))
            .collect()
    }

    fn hidden_popup_hwnds(&self) -> impl Iterator<Item = isize> + '_ {
        self.hidden_by_toggle
            .iter()
            .filter(|e| matches!(e.method, HideMethod::Hide { .. }))
            .map(|e| e.hwnd)
    }
}

/// Tracks per-monitor Show Desktop toggle state independently for every monitor.
#[derive(Debug, Default)]
pub struct ToggleTracker {
    snapshots: HashMap<isize, MonitorSnapshot>,
}

impl ToggleTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Computes the next toggle action for `monitor_id` given its current visible/minimized
    /// eligible windows ordered from front-most (index 0) to back-most (last index).
    pub fn toggle_monitor(
        &mut self,
        monitor_id: isize,
        current_windows: &[WindowEntry],
    ) -> ToggleAction {
        let current_set: HashSet<isize> = current_windows.iter().map(|w| w.hwnd).collect();
        let all_currently_minimized = current_windows.iter().all(|w| w.is_minimized);

        let can_restore = match self.snapshots.get(&monitor_id) {
            Some(snapshot) => {
                !snapshot.hidden_by_toggle.is_empty()
                    && all_currently_minimized
                    && snapshot.minimizable_windows == current_set
            }
            None => false,
        };

        if can_restore {
            let snapshot = self
                .snapshots
                .remove(&monitor_id)
                .expect("snapshot verified present");
            // Reverse from top-to-bottom into bottom-to-top so restoring in order
            // places the originally front-most window back on top.
            let restore_order: Vec<RestoreEntry> =
                snapshot.hidden_by_toggle.into_iter().rev().collect();
            return ToggleAction::Restore(restore_order);
        }

        // Preserve any previously SW_HIDE'd popups from an invalidated snapshot so they
        // are never stranded invisible.
        let prev_hidden_popups: Vec<RestoreEntry> = self
            .snapshots
            .remove(&monitor_id)
            .map(|snap| {
                snap.hidden_popup_entries()
                    .into_iter()
                    .filter(|e| !current_set.contains(&e.hwnd))
                    .collect()
            })
            .unwrap_or_default();

        let visible_windows: Vec<&WindowEntry> = current_windows
            .iter()
            .filter(|w| !w.is_minimized)
            .collect();

        if visible_windows.is_empty() {
            // Nothing visible to minimize/hide. If any popups were still hidden from an
            // invalidated snapshot, restore them so they are never stranded hidden.
            if !prev_hidden_popups.is_empty() {
                let restore_order: Vec<RestoreEntry> =
                    prev_hidden_popups.into_iter().rev().collect();
                return ToggleAction::Restore(restore_order);
            }
            return ToggleAction::NoOp;
        }

        let to_hide_or_minimize: Vec<HideEntry> = visible_windows
            .iter()
            .map(|w| HideEntry {
                hwnd: w.hwnd,
                can_minimize: w.can_minimize,
            })
            .collect();

        let mut hidden_by_toggle: Vec<RestoreEntry> = visible_windows
            .iter()
            .map(|w| RestoreEntry {
                hwnd: w.hwnd,
                method: if w.can_minimize {
                    HideMethod::Minimize {
                        was_maximized: w.is_maximized,
                    }
                } else {
                    HideMethod::Hide { owner: w.owner }
                },
            })
            .collect();
        // Carry forward still-hidden popups behind newly minimized windows so a subsequent
        // Win+D restores everything on this monitor cleanly.
        hidden_by_toggle.extend(prev_hidden_popups);

        // Only windows that remain visible-enumerable (minimizable windows, whether newly
        // minimized or already minimized) will appear in `current_windows` on the next press.
        let minimizable_windows: HashSet<isize> = current_windows
            .iter()
            .filter(|w| w.can_minimize || w.is_minimized)
            .map(|w| w.hwnd)
            .collect();

        self.snapshots.insert(
            monitor_id,
            MonitorSnapshot {
                minimizable_windows,
                hidden_by_toggle,
            },
        );

        ToggleAction::MinimizeOrHide(to_hide_or_minimize)
    }

    /// Removes saved snapshots for monitors that are no longer connected, returning any
    /// `SW_HIDE` window handles from those snapshots so the caller can re-show them.
    pub fn retain_monitors(&mut self, active_monitors: &HashSet<isize>) -> Vec<isize> {
        let mut stranded = Vec::new();
        self.snapshots.retain(|mon, snap| {
            if active_monitors.contains(mon) {
                true
            } else {
                stranded.extend(snap.hidden_popup_hwnds());
                false
            }
        });
        stranded
    }

    /// Releases and returns any `SW_HIDE` popups owned by `owner_hwnd` (in back-to-front order)
    /// when `owner_hwnd` was minimized in the same monitor snapshot and just became visible again
    /// (e.g., clicked on the taskbar).
    pub fn take_hidden_popups_for_owner(&mut self, owner_hwnd: isize) -> Vec<isize> {
        let mut restored = Vec::new();
        for snap in self.snapshots.values_mut() {
            if !snap.minimizable_windows.contains(&owner_hwnd) {
                continue;
            }
            let mut remaining = Vec::with_capacity(snap.hidden_by_toggle.len());
            let mut matched = Vec::new();
            for entry in snap.hidden_by_toggle.drain(..) {
                if matches!(entry.method, HideMethod::Hide { owner: Some(o) } if o == owner_hwnd) {
                    matched.push(entry.hwnd);
                } else {
                    remaining.push(entry);
                }
            }
            snap.hidden_by_toggle = remaining;
            // Reverse from top-to-bottom into bottom-to-top so front-most popup stays on top.
            restored.extend(matched.into_iter().rev());
        }
        restored
    }

    /// Clears all saved monitor snapshots, returning any `SW_HIDE` window handles so the
    /// caller can re-show them.
    pub fn clear(&mut self) -> Vec<isize> {
        let mut stranded = Vec::new();
        for snap in self.snapshots.values() {
            stranded.extend(snap.hidden_popup_hwnds());
        }
        self.snapshots.clear();
        stranded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(hwnd: isize, is_minimized: bool, is_maximized: bool) -> WindowEntry {
        WindowEntry {
            hwnd,
            is_minimized,
            is_maximized,
            can_minimize: true,
            owner: None,
        }
    }

    fn popup(hwnd: isize) -> WindowEntry {
        WindowEntry {
            hwnd,
            is_minimized: false,
            is_maximized: false,
            can_minimize: false,
            owner: None,
        }
    }

    fn owned_popup(hwnd: isize, owner: isize) -> WindowEntry {
        WindowEntry {
            hwnd,
            is_minimized: false,
            is_maximized: false,
            can_minimize: false,
            owner: Some(owner),
        }
    }

    fn hide_min(hwnd: isize) -> HideEntry {
        HideEntry {
            hwnd,
            can_minimize: true,
        }
    }

    fn hide_popup(hwnd: isize) -> HideEntry {
        HideEntry {
            hwnd,
            can_minimize: false,
        }
    }

    fn restore_min(hwnd: isize, was_maximized: bool) -> RestoreEntry {
        RestoreEntry {
            hwnd,
            method: HideMethod::Minimize { was_maximized },
        }
    }

    fn restore_popup(hwnd: isize) -> RestoreEntry {
        RestoreEntry {
            hwnd,
            method: HideMethod::Hide { owner: None },
        }
    }

    fn all_minimized(entries: &[WindowEntry]) -> Vec<WindowEntry> {
        entries
            .iter()
            .filter(|w| w.can_minimize || w.is_minimized)
            .map(|w| WindowEntry {
                is_minimized: true,
                ..*w
            })
            .collect()
    }

    #[test]
    fn first_press_minimizes_only_visible_and_second_press_restores_in_reverse_z_order() {
        let mut tracker = ToggleTracker::new();
        let mon = 100;

        // Z-order: 1 (front, maximized), 2 (already minimized), 3 (back, normal)
        let initial = vec![
            win(1, false, true),
            win(2, true, false),
            win(3, false, false),
        ];

        assert_eq!(
            tracker.toggle_monitor(mon, &initial),
            ToggleAction::MinimizeOrHide(vec![hide_min(1), hide_min(3)])
        );

        let after_min = all_minimized(&initial);
        assert_eq!(
            tracker.toggle_monitor(mon, &after_min),
            ToggleAction::Restore(vec![restore_min(3, false), restore_min(1, true)])
        );

        assert_eq!(
            tracker.toggle_monitor(mon, &initial),
            ToggleAction::MinimizeOrHide(vec![hide_min(1), hide_min(3)])
        );
    }

    #[test]
    fn non_minimizable_popup_is_hidden_and_restored_alongside_normal_windows() {
        let mut tracker = ToggleTracker::new();
        let mon = 100;

        // Pinned popup (50) in front of normal maximized window (1)
        let initial = vec![popup(50), win(1, false, true)];

        assert_eq!(
            tracker.toggle_monitor(mon, &initial),
            ToggleAction::MinimizeOrHide(vec![hide_popup(50), hide_min(1)])
        );

        // After hiding popup 50 and minimizing window 1, only minimized window 1 is visible-enumerated.
        let after = all_minimized(&initial);
        assert_eq!(after.len(), 1);
        assert_eq!(
            tracker.toggle_monitor(mon, &after),
            ToggleAction::Restore(vec![restore_min(1, true), restore_popup(50)])
        );
    }

    #[test]
    fn standalone_popup_on_empty_monitor_toggles_cleanly() {
        let mut tracker = ToggleTracker::new();
        let mon = 200;

        assert_eq!(
            tracker.toggle_monitor(mon, &[popup(50)]),
            ToggleAction::MinimizeOrHide(vec![hide_popup(50)])
        );

        // Monitor now has no visible windows at all; second press restores the hidden popup.
        assert_eq!(
            tracker.toggle_monitor(mon, &[]),
            ToggleAction::Restore(vec![restore_popup(50)])
        );
    }

    #[test]
    fn hidden_popup_is_not_stranded_when_snapshot_invalidated_or_cleared() {
        let mut tracker = ToggleTracker::new();
        let mon = 100;

        tracker.toggle_monitor(mon, &[popup(50), win(1, false, false)]);

        // Window 1 is closed externally; pressing Win+D restores the hidden popup instead of stranding it.
        assert_eq!(
            tracker.toggle_monitor(mon, &[]),
            ToggleAction::Restore(vec![restore_popup(50)])
        );

        // Hide again, then clear (e.g. app exit / pause): returns hidden popup handle to re-show.
        tracker.toggle_monitor(mon, &[popup(50)]);
        assert_eq!(tracker.clear(), vec![50]);
    }

    #[test]
    fn manual_restore_of_one_window_invalidates_snapshot() {
        let mut tracker = ToggleTracker::new();
        let mon = 100;
        let initial = vec![win(1, false, false), win(2, false, true)];

        assert_eq!(
            tracker.toggle_monitor(mon, &initial),
            ToggleAction::MinimizeOrHide(vec![hide_min(1), hide_min(2)])
        );

        let changed = vec![win(2, false, true), win(1, true, false)];
        assert_eq!(
            tracker.toggle_monitor(mon, &changed),
            ToggleAction::MinimizeOrHide(vec![hide_min(2)])
        );

        let all_min = all_minimized(&changed);
        assert_eq!(
            tracker.toggle_monitor(mon, &all_min),
            ToggleAction::Restore(vec![restore_min(2, true)])
        );
    }

    #[test]
    fn new_window_opened_invalidates_snapshot() {
        let mut tracker = ToggleTracker::new();
        let mon = 100;
        let initial = vec![win(1, false, false)];

        assert_eq!(
            tracker.toggle_monitor(mon, &initial),
            ToggleAction::MinimizeOrHide(vec![hide_min(1)])
        );

        let with_new = vec![win(99, false, false), win(1, true, false)];
        assert_eq!(
            tracker.toggle_monitor(mon, &with_new),
            ToggleAction::MinimizeOrHide(vec![hide_min(99)])
        );
    }

    #[test]
    fn window_closed_while_minimized_invalidates_snapshot() {
        let mut tracker = ToggleTracker::new();
        let mon = 100;
        let initial = vec![win(1, false, false), win(2, false, false)];

        assert_eq!(
            tracker.toggle_monitor(mon, &initial),
            ToggleAction::MinimizeOrHide(vec![hide_min(1), hide_min(2)])
        );

        let remaining = vec![win(1, true, false)];
        assert_eq!(tracker.toggle_monitor(mon, &remaining), ToggleAction::NoOp);
    }

    #[test]
    fn window_moved_onto_monitor_while_minimized_invalidates_snapshot() {
        let mut tracker = ToggleTracker::new();
        let mon = 100;
        let initial = vec![win(1, false, false)];

        assert_eq!(
            tracker.toggle_monitor(mon, &initial),
            ToggleAction::MinimizeOrHide(vec![hide_min(1)])
        );

        let with_moved = vec![win(1, true, false), win(2, true, false)];
        assert_eq!(tracker.toggle_monitor(mon, &with_moved), ToggleAction::NoOp);
    }

    #[test]
    fn already_minimized_monitor_never_unminimizes() {
        let mut tracker = ToggleTracker::new();
        let mon = 100;
        let already_min = vec![win(1, true, false), win(2, true, true)];

        assert_eq!(tracker.toggle_monitor(mon, &already_min), ToggleAction::NoOp);
        assert_eq!(tracker.toggle_monitor(mon, &already_min), ToggleAction::NoOp);
    }

    #[test]
    fn empty_monitor_is_noop() {
        let mut tracker = ToggleTracker::new();
        assert_eq!(tracker.toggle_monitor(100, &[]), ToggleAction::NoOp);
    }

    #[test]
    fn monitors_track_state_independently() {
        let mut tracker = ToggleTracker::new();
        let mon_a = 1;
        let mon_b = 2;

        let a_open = vec![win(10, false, false), win(11, false, true)];
        let b_open = vec![win(20, false, false)];

        assert_eq!(
            tracker.toggle_monitor(mon_a, &a_open),
            ToggleAction::MinimizeOrHide(vec![hide_min(10), hide_min(11)])
        );
        assert_eq!(
            tracker.toggle_monitor(mon_b, &b_open),
            ToggleAction::MinimizeOrHide(vec![hide_min(20)])
        );

        assert_eq!(
            tracker.toggle_monitor(mon_b, &all_minimized(&b_open)),
            ToggleAction::Restore(vec![restore_min(20, false)])
        );
        assert_eq!(
            tracker.toggle_monitor(mon_a, &all_minimized(&a_open)),
            ToggleAction::Restore(vec![restore_min(11, true), restore_min(10, false)])
        );
    }

    #[test]
    fn retain_monitors_prunes_disconnected_displays_and_returns_hidden_popups() {
        let mut tracker = ToggleTracker::new();
        let a_open = vec![popup(99), win(10, false, false)];
        let b_open = vec![win(20, false, false)];

        tracker.toggle_monitor(1, &a_open);
        tracker.toggle_monitor(2, &b_open);

        let active: HashSet<isize> = [2].into_iter().collect();
        let stranded = tracker.retain_monitors(&active);
        assert_eq!(stranded, vec![99]);

        assert_eq!(
            tracker.toggle_monitor(1, &all_minimized(&a_open)),
            ToggleAction::NoOp
        );
        assert_eq!(
            tracker.toggle_monitor(2, &all_minimized(&b_open)),
            ToggleAction::Restore(vec![restore_min(20, false)])
        );
    }

    #[test]
    fn restoring_owner_from_taskbar_releases_its_hidden_popups() {
        let mut tracker = ToggleTracker::new();
        let mon = 100;

        // Two pinned usercards (50 in front of 51) owned by Technorino main window (1)
        let initial = vec![
            owned_popup(50, 1),
            owned_popup(51, 1),
            win(1, false, false),
            win(2, false, false),
        ];
        assert_eq!(
            tracker.toggle_monitor(mon, &initial),
            ToggleAction::MinimizeOrHide(vec![
                hide_popup(50),
                hide_popup(51),
                hide_min(1),
                hide_min(2),
            ])
        );

        // User clicks Technorino (1) on the taskbar: popups 51 then 50 (back-to-front) are returned.
        assert_eq!(tracker.take_hidden_popups_for_owner(1), vec![51, 50]);
        // Repeated event for the same owner is a no-op.
        assert_eq!(tracker.take_hidden_popups_for_owner(1), Vec::<isize>::new());
        // Unrelated owner on another monitor is untouched.
        assert_eq!(tracker.take_hidden_popups_for_owner(999), Vec::<isize>::new());
    }

    #[test]
    fn restoring_owner_on_other_monitor_does_not_release_cross_monitor_popup() {
        let mut tracker = ToggleTracker::new();

        // Usercard (50) dragged onto Monitor 2 while owner (1) lives on Monitor 1
        tracker.toggle_monitor(2, &[owned_popup(50, 1)]);

        // Owner (1) was NOT minimized in Monitor 2's snapshot, so clicking (1) on Monitor 1
        // does not unhide Monitor 2's hidden usercard.
        assert_eq!(tracker.take_hidden_popups_for_owner(1), Vec::<isize>::new());
    }
}
