# Old Light, the hidden game

The map has a game inside, in the desktop app and on the web page. The code is in [src/game](../src/game).

**To start it**, type `turbo` in the 3D map, on any keyboard layout and without long pauses. Without a keyboard, click five times on the title of the side panel. `Esc` pauses, and from there one can leave. The map then is as it was before. On the web page, the [2D sky](sky-2d.md) goes on too, if the game was started from there.

## What it is about

It is the year 2200. A trader flies between real stars, with trade, jobs and fights as in the space games of the 1980s, and looks for a lost ship, the *Cassandra*. She has sent the date by radio since 2050, and radio is only as fast as light. So the date that arrives at a star tells how far she is from it: each one draws a sphere on the map, and she is where they meet.

Then the player looks back: somebody who is 40 light-years from a place sees what happened there 40 years ago.

## What is real and what is not

| Real | Invented |
|---|---|
| The stars, their places, distances, colors and names. They are the [bright stars](../science/README.md) of the map | A station at each star, goods and their prices, pirates |
| How long light needs from one star to another | Jumps faster than light, the *Cassandra*, all of her story |
| Temperature, size and brightness of stars, computed from their color and magnitude with published relations, see [stars.rs](../src/game/stars.rs) | The borders between the kinds of stars, which are only for the prices |
| How uncertain distances are. Jumps to such stars can need more fuel | Better distances from the ship's telescope. Its geometry is right, but the results are part of the game |
| Kinds of the 180 stars that are too bright for Gaia to measure their color, from their spectral types in SIMBAD | |
| The facts about stars, each with its source, see [facts.rs](../src/game/facts.rs) | |

In the game, blue text is for what was measured or follows from it.

- **Fainter stars are missing** as places to go. The list ends at about magnitude 6.7, so most red dwarfs near the Sun are not in it, although they are the most common stars.
- **Stars closer than 0.15 pc to each other** are one place, named after the brightest one.
- **The station is where the star gives as much light as the Sun gives to the Earth.** That is why cool stars look large from there and hot ones small.
- **Stars do not move.** Until 2200, nearly all of them would by much less than a light-year.

## How it works

- `Camera3D::attitude` lets the camera roll, which the map itself never does. The eye is exactly at the star, which the map therefore does not draw. The game draws it as a disc instead.
- Ships are some meters to kilometers away, in coordinates of their own around the station, but with the same direction and projection as the stars (`Lens` in [math.rs](../src/game/math.rs)).
- During a jump, the camera flies the straight way past the real stars.
- The rules ([economy.rs](../src/game/economy.rs), [missions.rs](../src/game/missions.rs), [story.rs](../src/game/story.rs), [flight.rs](../src/game/flight.rs)) know nothing about the screen, so tests can play whole games.
- The game is saved at each station and after each jump: in `game.json` next to the other files of the app, or in the storage of the browser.
- **It is only in English.** Its texts are not in the tables of [src/i18n](../src/i18n).
- It has no sound.

Pictures of all screens, without starting the app: `cargo test --bin roman-star-map -- --include-ignored game::chart game::screens game::cockpit`, with a folder for them in the variable `GAME_PICTURES`.
