# Marey: measuring motion from pixels

Marey sees the same evidence a viewer sees: images in sequence. It has no access to the animated app's layout tree, easing function or render loop. That sets the boundary for every readout. Frame intervals are observations, a spring is a fit, and a longer flash is a simulation.

## One sequence, three views

A `CapturedFrame` carries dimensions, a BGRA pixel buffer and a timestamp in milliseconds. `src/analysis.rs` turns a sequence into a `MotionReport`. The three lenses answer different questions about the same input:

| Lens | Evidence | What to look for |
| --- | --- | --- |
| Chronophotograph | Multiple exposures at a selectable stride, plus a tracked position over time | Uneven spacing, overshoot and settling |
| Motion Heat | Three successive image differences with decaying weights over a dim silhouette | Where pixels changed, including changes away from the tracked point |
| 30 fps Proof | A contact sheet split by sampling phase | Which sample positions intersect a cue |

The first two views need no knowledge of the target's animation framework. The third needs a clock assumption. Keeping that assumption explicit is particularly important for live captures.

## Where the clock comes from

`src/capture.rs` keeps window and desktop capture separate. Their failures mean different things.

- **Window:** `PrintWindow` with `PW_RENDERFULLCONTENT` asks the target to paint into a bitmap. The capture worker checks the window owner and dimensions during the burst and timestamps successful paints with `QueryPerformanceCounter`. An obscured window may still paint, but a slow target limits throughput. A failed window request never silently switches to desktop pixels.
- **Screen:** DXGI Desktop Duplication probes attached outputs within a time budget. If none yields a usable burst, the screen path falls back to a centered GDI `BitBlt` crop. A session without a usable display may provide neither. Window capture remains a separate option.
- **Files and specimens:** Windows Imaging Component (WIC) decodes naturally sorted image files. The app assigns them a 120 Hz clock; it cannot infer the original presentation times from file order. Built-in specimens generate pixels on a known timeline, including deliberate gaps and repeats.

A **gap** is an unusually long interval between samples. A **stall** is a repeated image during otherwise continuing motion. The latter needs more than pixel equality: the tracker checks movement on either side of the repeat and uses surrounding image differences as corroboration. A spring can pause at its turning point without dropping a frame. Neither marker alone identifies which process caused a hitch.

## From a moving edge to a curve

### 1. Locate the same patch

The tracker seeds a patch automatically or uses a point selected on the plate. It scores a candidate by the **sum of absolute differences** (SAD) across sampled color channels, normalized by the number of comparisons. Lower is better. A small distance penalty breaks ties in favor of nearby matches.

The search starts near the position predicted by the previous velocity. It checks a coarse grid, refines the winner down to individual pixels and can search more widely after a poor match on a textured patch. Repeating rows can still fool it. Retargeting a distinctive corner changes the evidence available to the tracker.

For a sub-pixel estimate, let `L`, `C` and `R` be the unpenalized costs one pixel left of the minimum, at the minimum and one pixel right. The vertex of the parabola through those samples gives the horizontal correction:

```text
offset = (L - R) / (2 * (L + R - 2*C))
```

The tracker repeats the calculation vertically. It clamps each correction to half a pixel and skips refinement at an edge, on an exact match or when the curvature is too small. Fractional coordinates describe an interpolated minimum, not extra image resolution.

### 2. Fit two explanations

The solver projects the tracked path onto an axis and normalizes the active part of the transition. Both models use the same samples.

- **Damped spring.** For unit target position, `m x'' + c x' + k(x − 1) = 0`, where `k` is stiffness, `c` damping and `m` mass. Multiplying all three by the same factor leaves the trajectory unchanged. The fitter therefore fixes `m = 1`, searches frequency and damping ratio, then converts back to `k` and `c` using the measured duration. The evaluator handles underdamped, critical and overdamped responses.
- **Cubic Bézier.** The curve parameter is not elapsed time. For each candidate pair of horizontal controls, the solver inverts `x(s) = t` with bounded Newton steps and a bisection fallback. The vertical controls then form a two-variable least-squares problem. Constraining `0 ≤ y₁ ≤ y₂ ≤ 1` gives a monotone CSS alternative; it cannot reproduce a spring's overshoot.

### 3. Decide whether to trust the result

For sufficient travel and texture, Marey recommends the smaller root-mean-square error. With fewer than three usable samples, less than four pixels of travel or too little patch contrast, it reports low displacement instead.

`R² = 1 − residual sum of squares / total sum of squares` compares a fit with predicting the mean position. A negative score means the mean would have done better. A slide out and back can produce exactly that result because neither model segments a second transition. The score is preserved for reporting; only the factor used in confidence is clamped to `[0, 1]`. Good pixel tracking cannot rescue a bad model.

## Four witnesses: a worked example

At **120 Hz → 30 fps**, an ideal recorder takes every fourth source frame. Its initial alignment determines which row it sees. The built-in confirmation flash starts at zero-based tick 13.

| Phase | Nearby source ticks | Flash at 13 only | Hold through 16 |
| --- | --- | --- | --- |
| `4n+0` | 12, 16, 20 | Miss | 16 |
| `4n+1` | 13, 17, 21 | 13 | 13 |
| `4n+2` | 14, 18, 22 | Miss | 14 |
| `4n+3` | 15, 19, 23 | Miss | 15 |

One tick lasts about 8.33 ms. Adding three ticks makes a 33.33 ms cue and covers every residue modulo four. The proof counts **distinct phases**, not the number of bright thumbnails.

To measure natural width, Marey compares each exposure with the **same pre-cue image**. A moving card can remain visible without looking identical in successive frames. The run ends when the change falls below one eighth of the onset signal, with an eight-tick observation limit.

**Simulated hold** extends the interval within the sequence bounds. The contact sheet reuses the cue exposure for hits. Adjusting the hold updates the phase calculation without rewriting pixels or refitting motion. Moving the onset remeasures the local baseline.

The implementation uses four phases at source rates of at least 90 Hz and two below that threshold. These are discrete sampling models, exact for uniform 120 Hz and 60 Hz input respectively. Irregular timestamps, other rates and frame blending limit what the rows predict about a real recording.

## A native bench that sleeps

Marey ships as one Windows 11 x64 Rust executable, roughly 820 KB in a stripped release build. Win32 owns windows, menus, input and the tray icon. Direct2D 1.1 draws onto a Direct3D 11 surface, DirectWrite lays out text and a DXGI `FLIP_DISCARD` swap chain presents the result. WASAPI supplies optional tactile clicks.

When motion stops, the message loop in `src/main.rs` blocks in `GetMessageW`. A Win32 timer expires transient notices rather than keeping the animation loop alive. A quiet-window measurement rounded to **0.00% idle CPU**. That observation does not cover capture, analysis or active animation.

### Two ways Windows can call back before a handler returns

1. **Redrawing a menu.** `DrawMenuBar` can synchronously trigger `WM_UAHDRAWMENU` and `WM_UAHDRAWMENUITEM` while a theme change already holds a mutable `RefCell` borrow. The dark menu handlers read a lock-free `AtomicBool` instead of borrowing the app again. Relaxed ordering suffices because the flag conveys only the color choice. Paint and resize paths use `try_borrow_mut()` to tolerate nested calls.
2. **Opening a dialog.** File pickers and tray menus run nested message loops. A command records a `PendingDialog` and returns. The outer loop drains that request, releases the `RefCell` borrow, opens the modal UI and borrows the app again only to apply the result. Windows can re-enter the procedure, but the dialog never holds a mutable borrow across that boundary.

### Why export happens before presentation

With `FLIP_DISCARD`, the app cannot rely on the previous back buffer's contents after `Present()`. For a PNG request, `src/render.rs` finishes a fresh draw with `EndDraw()`, copies the back buffer into a CPU-readable D3D11 staging texture and maps it **before** `Present()`. The readback respects `RowPitch` rather than assuming tightly packed rows, converts BGRA to RGB and uses a guard to unmap even on an early return. Ordinary presentation skips this copy.
