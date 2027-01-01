# Old Light, the hidden game

The star map contains a hidden space-trading game, playable in both the desktop app and the web version. Its code lives in [src/game](../src/game).

**To launch it,** type `turbo` while viewing the 3D map, on any keyboard layout and without long pauses between the keys. Without a keyboard, click or tap the title of the side panel five times. Press `Esc` to pause, or to exit back to the map, which returns exactly as you left it. On the web page, if you launched the game from the [2D sky](sky-2d.md), you return there as well.

## Premise

The year is 2200. You fly a small merchant ship between real stars, trading, taking contracts and fighting pirates in the spirit of the space games of the 1980s, while you search for a lost ship, the *Cassandra*. She has been broadcasting the date since 2050. Because radio travels only at the speed of light, the date that arrives at a star reveals how far she is from it: each reading draws a sphere on the star chart, and she is where the spheres meet.

Once you have found her, you outrun the light itself. From a star 40 light-years away, you can watch what happened to her 40 years ago.

## Real astronomy and fiction

| Real astronomy | Fiction |
|---|---|
| The positions, distances, colors and names of the stars, from the map's [bright stars](../science/README.md) | A station at every star, the goods and their prices, pirates |
| The time light takes to travel between them | Jumps faster than light, the *Cassandra* and her story |
| The temperature, radius and luminosity of each star, derived from its color and magnitude with published relations (see [stars.rs](../src/game/stars.rs)) | The boundaries between the kinds of stars, which serve only to set prices |
| How uncertain the distances are, which is why the first jump to some stars can take extra fuel | The better distances from the ship's telescope: the geometry is right, but the results are part of the game |
| The kinds of the 180 stars that are too bright for Gaia to measure their color, from their spectral types in SIMBAD | |
| The facts about stars, each linked to its source (see [facts.rs](../src/game/facts.rs)) | |

Throughout the game, blue text marks what was measured or follows from measurements.

- **Fainter stars are missing** as destinations. The list ends at about magnitude 6.7, so it leaves out most red dwarfs near the Sun, although they are the most common stars of all.
- **Stars within 0.15 pc of each other** count as one system, named after the brightest of them.
- **Each station is placed where its star gives as much light as the Sun gives the Earth.** That is why cool stars loom large from there, while hot ones look small.
- **The stars do not move.** By 2200, nearly all of them would have moved by much less than a light-year.

## How it works

- `Camera3D::attitude` lets the camera roll, which the map itself never does. The camera sits exactly at the star, where the map does not draw it, so the game draws the star as a disc instead.
- Ships are meters to kilometers away, in coordinates of their own around the station, but they share the orientation and projection of the stars (`Lens` in [math.rs](../src/game/math.rs)).
- During a jump, the camera flies in a straight line past the real stars along the way.
- The rules ([economy.rs](../src/game/economy.rs), [missions.rs](../src/game/missions.rs), [story.rs](../src/game/story.rs), [flight.rs](../src/game/flight.rs)) know nothing about the screen, so tests can play whole games.
- Progress is saved on docking and after every jump: in `game.json`, next to the app's other files, or in the browser's storage.
- **Saved games remember facts by their `id`** and bounties by the name of the ship. Reword a fact freely, but never change its `id`, and keep old ship names recognizable in [missions.rs](../src/game/missions.rs).
- **The game is only in English.** Its texts are not in the translation tables of [src/i18n](../src/i18n).
- It has no sound.

## Writing style

People and the story speak in full, varied sentences with a dry sense of humor. The ship's computer, buttons and headings are terse. Always write "dock" and "the Sun", never "land" or "Sol".

To draw pictures of every screen without starting the app, run `cargo test --bin roman-star-map -- --include-ignored game::chart game::screens game::cockpit`, with the variable `GAME_PICTURES` set to a folder for them.
