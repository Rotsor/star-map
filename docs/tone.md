# Tone mapping and spill

How the light of the night sky becomes colors of the screen, and the rules that every version of it has to keep. The code is `Tone` in [night_sky.rs](../src/night_sky.rs), with a copy for the graphics card in [tone.wgsl](../src/web/tone.wgsl), [spill.wgsl](../src/web/spill.wgsl) and [show.wgsl](../src/web/show.wgsl), for the web version and the desktop app.

## The steps

1. **Sum.** Dots, glows and haze add up to one image of light, without any limit. Later steps only see this sum.
2. **Spill** (`Tone::spill_over`). Light that is too bright for its pixel moves to the pixels around it.
3. **Curve** (`Tone::apply`). Contrast, colors and compression, the same for every pixel and only from its own light.

**The order matters.** Nothing may be added to the image after the curve, and spill may not use its result.

## The rules

`x` is the image of light, `S` is spill and `T` is the curve.

**Spill may bring back light that compression loses, but never more than that:**

> mean `T(x)` ≤ mean `T(S(x))` ≤ `T(`mean `x)`
>
> stars without spill ≤ stars with spill ≤ haze with the same light

This follows from two rules for `S`:

1. **It makes no light.** The sum afterwards is at most the sum before. It is less if `Amount` or `Growth` is below 1, or if light leaves the image.
2. **Light only goes from pixels that are brighter than white to darker ones, and fills those up to white at most.** White is `Tone::white_light`, the least light that the curve shows as full white.

Why that is enough:

- *Lower bound.* Pixels that give light away stay full white, and all others only get more. So no pixel gets darker.
- *Upper bound.* The curve compresses, so the same light looks brightest when it is spread evenly (Jensen's inequality). Haze is light that is spread evenly.

A special case is easy to check by eye: **an even area looks the same with and without spill.**

## What follows from them

- **Spill starts where the curve reaches white, not where light reaches 1.** With softer whites, that is later, and discs are smaller.
- **The curve has to reach white somewhere.** So `Hard Whites` below 0.1 count as 0.1 (`SOFTEST_WHITES`), which is white at a light of 10. Up to a light of 1, this changes the curve by at most 0.005.
- **Haze is no special case.** Clouds that are brighter than white spill at their edges, as a dense field of stars does.
- **Filling pixels only partly is fine**, as long as they never get more than their room, and what is left goes on or gets lost.

Where the bounds are not exact: `Contrast` above 1 makes the darkest part of the curve bend the other way, so there stars can be a little brighter than haze, also without spill. The rule about even areas holds for every setting.

## Large discs

The last of the images that light spreads in has pixels as large as 64 on the screen. Two things keep them from showing:

- **Room fills up gradually** (`Tone::fill`), by `x / √(1 + x²)` where `x` is the light for the room. With a hard limit instead, a disc is a group of full pixels with corners.
- **The way back is smooth.** All images but the finest are enlarged with a cubic B-spline (`SPILL_SMOOTH`).

## Labels and menus

With `Over Menus and Labels`, light spills as if it did that in the eye, which sees labels and menus too. The processor's version does not have this.

1. Labels and menus are drawn to an image of their own, which also has how much of the sky they cover.
2. Only light that nothing covers can spill. What is outside the view has none.
3. A label or menu counts as the light that would look as bright (`light_like`, the inverse of the curve). It gets light by the same two rules as the sky, so a white label gets none.
4. It keeps its own color, and only the difference that the light makes is added.

Nothing covers most of the sky, and there every step is the same as without this.

## The tests

In `night_sky.rs`:

| Test | Rule |
|---|---|
| `test_spill_leaves_even_light_alone` | Even areas do not change, for all settings |
| `test_stars_are_never_brighter_than_haze_with_the_same_light` | Both bounds, for random fields of stars |
| `test_spill_makes_no_light` | The sum does not grow |
| `test_large_discs_are_round` | The large pixels do not show |

`--verify-gpu-stars` compares the drawing on the graphics card with the one on the processor. It runs in the desktop app, whose shaders the web version shares. Nothing compares the picture in a browser automatically, so look at it after a change.

## What went wrong before (until 2026-12-28)

Spill took all light above 1, but the curve got the same light too, and both results were added. Just above 1, more light counted about 1.3 times. An even field of faint stars went from half brightness to full white with only 35% more light, so dense star clouds became white patches with hard edges. Contrast came before spill as well, and made concentrated light stronger than the same light as haze. The web version left the haze out of spill, which hid this for the clouds of the Milky Way, but not for stars.
