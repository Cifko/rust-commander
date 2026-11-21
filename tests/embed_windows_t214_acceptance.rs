//! Independent acceptance tests for T214 (F42), the pure helpers in
//! `src/viewer/embed_windows.rs`: [`strip_frame_styles`]/
//! [`strip_frame_ex_styles`] (5.22 "embed" step 4's bit math) and
//! [`pick_candidate`] (5.22 "find_window"'s own selection rule).
//!
//! T214's own task bullet and CLAUDE.md's headless-testing rule limit this
//! whole file to those three pure functions - nothing here calls a real
//! Win32 API, launches a process, or opens a window. `Win32AppHost`'s own
//! OS-calling methods (`launch`/`find_window`/`embed`/`place`/`is_alive`/
//! `release`) are out of scope for `cargo test` entirely (DESIGN.md's own
//! T214 bullet list), and are exercised only by T215's manual check.
//!
//! These deliberately live in a separate integration-test crate from
//! `embed_windows.rs`'s own `#[cfg(test)] mod tests`, with independently
//! written literals/scenarios, per this project's tester convention (see
//! `tests/viewer_embed.rs`'s own module doc comment for why) - not a rerun
//! of the 13 unit tests already there.
//!
//! Sources: docs/DESIGN.md T214's own task bullet list and 5.22 "The real
//! host (`Win32AppHost`, Q235-Q240)" (the `find_window`/`embed` step 4 text).

use commander::viewer::embed_windows::{
    pick_candidate, strip_frame_ex_styles, strip_frame_styles, Candidate,
};

// ---- local copies of the Win32 bit values this file needs, independent of
// embed_windows.rs's own (private) constants -----------------------------

const WS_CAPTION: u32 = 0x00C0_0000;
const WS_THICKFRAME: u32 = 0x0004_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
const WS_POPUP: u32 = 0x8000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_EX_DLGMODALFRAME: u32 = 0x0000_0001;
const WS_EX_WINDOWEDGE: u32 = 0x0000_0100;
const WS_EX_CLIENTEDGE: u32 = 0x0000_0200;
const WS_EX_APPWINDOW: u32 = 0x0004_0000;

const ALL_FRAME_STYLE_BITS: u32 =
    WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_POPUP;
const ALL_FRAME_EX_STYLE_BITS: u32 =
    WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_DLGMODALFRAME;

// Two bits that are *not* part of either mask, used to confirm "nothing else
// is touched" without relying on the exact same single bit the module's own
// unit tests already used.
const PRESERVED_BIT_A: u32 = 0x0000_0004; // WS_VISIBLE-shaped, arbitrary.
const PRESERVED_BIT_B: u32 = 0x0010_0000; // WS_VSCROLL-shaped, arbitrary.

fn candidate(hwnd: isize, width: i32, height: i32) -> Candidate {
    Candidate {
        hwnd,
        visible: true,
        has_owner: false,
        tool_window: false,
        width,
        height,
    }
}

// =========================================================================
// strip_frame_styles / strip_frame_ex_styles boundary cases
// =========================================================================

#[test]
fn strip_frame_styles_is_idempotent_once_the_frame_bits_are_already_gone() {
    // Applying the transform to its own output a second time must change
    // nothing further: no double-toggling of WS_CHILD, no bit that comes
    // back after being removed once.
    let old = WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | PRESERVED_BIT_A;
    let once = strip_frame_styles(old);
    let twice = strip_frame_styles(once);
    assert_eq!(
        once, twice,
        "re-applying strip_frame_styles to an already-stripped style must be a no-op"
    );
}

#[test]
fn strip_frame_styles_with_only_ws_child_already_set_is_unchanged() {
    // A style that is *already* exactly what step 4 would produce (just
    // WS_CHILD, none of the frame bits) must come back identical - this is
    // the "already has WS_CHILD set" case called out in the task: nothing
    // should be double-set or spuriously cleared.
    let old = WS_CHILD;
    assert_eq!(strip_frame_styles(old), WS_CHILD);
}

#[test]
fn strip_frame_styles_all_removable_bits_set_plus_two_unrelated_bits_preserved() {
    // Every bit that must be removed, set at once, alongside two bits that
    // must survive untouched (different literals from embed_windows.rs's
    // own single-extra-bit unit test, to independently confirm only the
    // documented mask bits ever change).
    let old = ALL_FRAME_STYLE_BITS | PRESERVED_BIT_A | PRESERVED_BIT_B;
    let new = strip_frame_styles(old);
    assert_eq!(
        new & ALL_FRAME_STYLE_BITS,
        0,
        "every frame-style bit must be removed"
    );
    assert_ne!(new & WS_CHILD, 0, "WS_CHILD must be added");
    assert_eq!(
        new & (PRESERVED_BIT_A | PRESERVED_BIT_B),
        PRESERVED_BIT_A | PRESERVED_BIT_B,
        "bits outside the mask must survive untouched"
    );
    // And nothing *else* appeared: the result is exactly WS_CHILD plus the
    // two preserved bits, bit for bit.
    assert_eq!(new, WS_CHILD | PRESERVED_BIT_A | PRESERVED_BIT_B);
}

#[test]
fn strip_frame_styles_zero_input_still_gets_ws_child_added() {
    // None of the removable bits set at all - the function must still add
    // WS_CHILD (there is nothing to strip, but the "add WS_CHILD" half of
    // the contract is unconditional).
    assert_eq!(strip_frame_styles(0), WS_CHILD);
}

#[test]
fn strip_frame_ex_styles_is_idempotent_once_the_bits_are_already_gone() {
    let old = WS_EX_APPWINDOW | WS_EX_CLIENTEDGE | PRESERVED_BIT_A;
    let once = strip_frame_ex_styles(old);
    let twice = strip_frame_ex_styles(once);
    assert_eq!(
        once, twice,
        "re-applying strip_frame_ex_styles to an already-stripped ex-style must be a no-op"
    );
}

#[test]
fn strip_frame_ex_styles_all_four_bits_set_plus_two_unrelated_bits_preserved() {
    let old = ALL_FRAME_EX_STYLE_BITS | PRESERVED_BIT_A | PRESERVED_BIT_B;
    let new = strip_frame_ex_styles(old);
    assert_eq!(
        new,
        PRESERVED_BIT_A | PRESERVED_BIT_B,
        "only the two unrelated bits must survive; all four ex-style bits must be gone and \
         nothing else must appear (the ex-style variant never adds a bit, unlike \
         strip_frame_styles's WS_CHILD)"
    );
}

#[test]
fn strip_frame_ex_styles_zero_input_stays_zero() {
    // Unlike strip_frame_styles, this variant never adds anything - a zero
    // input with none of the four bits set must come back as zero.
    assert_eq!(strip_frame_ex_styles(0), 0);
}

// =========================================================================
// pick_candidate adversarial cases
// =========================================================================

#[test]
fn pick_candidate_empty_list_gives_none_not_a_panic() {
    assert_eq!(pick_candidate(&[]), None);
}

#[test]
fn pick_candidate_every_candidate_excluded_for_a_different_reason_gives_none() {
    let mut owned = candidate(1, 500, 500);
    owned.has_owner = true;
    let mut tool = candidate(2, 500, 500);
    tool.tool_window = true;
    let too_small = candidate(3, 50, 50);
    let mut invisible = candidate(4, 500, 500);
    invisible.visible = false;

    assert_eq!(
        pick_candidate(&[owned, tool, too_small, invisible]),
        None,
        "a list where every single candidate is excluded (for a different reason each) must \
         give None, never panic or fall back to an invalid one"
    );
}

#[test]
fn pick_candidate_tie_break_keeps_the_later_of_two_equal_areas() {
    // Two candidates with exactly the same area (100x200 and 200x100, both
    // 20_000). pick_candidate's own doc comment nails this down explicitly
    // as `Iterator::max_by_key`'s documented "last maximum wins" rule, so
    // this is not an unspecified tie-break - it is safe to assert on.
    let first = candidate(10, 100, 200);
    let second = candidate(20, 200, 100);
    assert_eq!(
        pick_candidate(&[first, second]),
        Some(20),
        "of two exactly-tied areas, the later one in the slice must win"
    );
}

#[test]
fn pick_candidate_tie_break_is_order_dependent_not_first_seen() {
    // Same two areas as above, reversed order - if the tie-break were
    // (incorrectly) "first seen wins", this would also return Some(20),
    // the same as the test above; proving it returns Some(10) here instead
    // pins the "last maximum wins" behaviour down for real rather than by
    // coincidence.
    let first = candidate(20, 200, 100);
    let second = candidate(10, 100, 200);
    assert_eq!(pick_candidate(&[first, second]), Some(10));
}

#[test]
fn pick_candidate_99x100_and_100x99_are_both_excluded_right_at_the_boundary() {
    // Tighter near-miss boundary cases than the module's own unit test
    // (which used a much bigger mismatch, 99x500/500x99): one pixel short
    // on *either* dimension alone, with the other dimension exactly at the
    // threshold, must still exclude the candidate.
    let width_one_short = candidate(1, 99, 100);
    let height_one_short = candidate(2, 100, 99);
    let winner = candidate(3, 100, 100);
    assert_eq!(
        pick_candidate(&[width_one_short, height_one_short, winner]),
        Some(3),
        "99x100 and 100x99 must both be excluded; only the exact 100x100 candidate passes"
    );
}

#[test]
fn pick_candidate_100x100_is_included_the_spec_says_at_least_100x100() {
    // 5.22's own wording is "at least 100x100" - confirms the boundary is
    // >=, not >, with a candidate that would lose a >= vs > mix-up either
    // way (no other candidate in the list, so any exclusion here would
    // surface as None instead of a silently-wrong different winner).
    let exactly_boundary = candidate(42, 100, 100);
    assert_eq!(pick_candidate(&[exactly_boundary]), Some(42));
}

// =========================================================================
// A realistic combined scenario
// =========================================================================

#[test]
fn pick_candidate_combined_scenario_mixing_every_exclusion_reason_and_two_valid_winners() {
    // Six candidates: one excluded for being owned, one for being a tool
    // window, one for being too small, one that stands in for an
    // "ApplicationFrameWindow"-classed window (per the review's confirmed
    // interpretation, Candidate carries no class-name field at all any
    // more - that check now lives only in Win32AppHost::embed, not here -
    // so from pick_candidate's point of view this is just an ordinary,
    // otherwise-valid candidate that must remain eligible), and two
    // genuinely valid candidates of different sizes.
    let mut owned = candidate(1, 900, 900);
    owned.has_owner = true;

    let mut tool_window = candidate(2, 900, 900);
    tool_window.tool_window = true;

    let too_small = candidate(3, 80, 80);

    // Stands in for the ApplicationFrameWindow case - deliberately a
    // perfectly ordinary, valid-shaped Candidate (see comment above).
    let application_frame_window_shaped = candidate(4, 150, 150); // area 22_500

    let valid_smaller = candidate(5, 200, 200); // area 40_000
    let valid_largest = candidate(6, 300, 300); // area 90_000, must win

    let candidates = [
        owned,
        tool_window,
        too_small,
        application_frame_window_shaped,
        valid_smaller,
        valid_largest,
    ];

    assert_eq!(
        pick_candidate(&candidates),
        Some(6),
        "the largest genuinely valid candidate must win, with the owned/tool/too-small \
         candidates excluded and the ApplicationFrameWindow-shaped one still eligible (just \
         not the largest)"
    );
}

#[test]
fn pick_candidate_combined_scenario_application_frame_window_shaped_candidate_can_itself_win() {
    // Same cast of exclusions as above, but this time the
    // "ApplicationFrameWindow"-shaped candidate is the largest valid one -
    // confirming pick_candidate really does treat it as a normal, eligible
    // candidate (able to win outright), not something silently skipped or
    // demoted. The real exclusion for an actual ApplicationFrameWindow
    // happens later, in Win32AppHost::embed's own independent
    // GetClassNameW check on the one window actually selected - not here.
    let mut owned = candidate(1, 900, 900);
    owned.has_owner = true;

    let mut tool_window = candidate(2, 900, 900);
    tool_window.tool_window = true;

    let too_small = candidate(3, 80, 80);

    let application_frame_window_shaped = candidate(4, 500, 500); // area 250_000, largest.
    let valid_other = candidate(5, 200, 200); // area 40_000.

    let candidates = [
        owned,
        tool_window,
        too_small,
        application_frame_window_shaped,
        valid_other,
    ];

    assert_eq!(pick_candidate(&candidates), Some(4));
}
