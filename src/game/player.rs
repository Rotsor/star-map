//! Everything that is saved.

use super::missions::Mission;
use super::story::Story;
use serde::{Deserialize, Serialize};

pub const NUM_GOODS: usize = 8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Player {
    pub version: u32,
    pub seed: u64,
    /// Number of jumps so far, which is also the clock of the markets.
    pub jumps: u32,
    /// The system, by [`super::galaxy::System::id`].
    pub at: u64,
    pub docked: bool,
    /// Where to wake up after a lost fight.
    pub last_dock: u64,
    pub cash: i64,
    /// In parsecs.
    pub fuel: f64,
    pub hull: f64,
    pub missiles: u32,
    /// Tons of each good.
    pub cargo: [u32; NUM_GOODS],
    /// What the tons on board have cost together.
    pub paid: [i64; NUM_GOODS],
    /// Levels from 0. See `economy.rs` for what they mean.
    pub hold: u8,
    pub drive: u8,
    pub laser: u8,
    pub shield: u8,
    pub scoop: bool,
    pub telescope: bool,
    /// Without repeats, in order.
    pub visited: Vec<u64>,
    /// What was sold where: system, good, tons that still weigh on the price, and the jump when that was counted.
    pub sold: Vec<(u64, u8, f32, u32)>,
    pub missions: Vec<Mission>,
    /// Numbers of offers that were taken or are done.
    pub taken: Vec<u64>,
    /// Stars whose distance was measured, and the new error in parsecs.
    pub measured: Vec<(u64, f64)>,
    pub sightings: Vec<super::missions::Sighting>,
    pub story: Story,
    /// Indices in [`super::facts::FACTS`] by their star and text would change, so these are hashes of the text.
    pub facts: Vec<u64>,
    pub kills: u32,
    pub earned: i64,
    /// Up on the stick lets the nose go down.
    pub inverted: bool,
    pub calm: bool,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            version: 1, seed: 1, jumps: 0, at: 0, docked: true, last_dock: 0, cash: 200, fuel: 20.0, hull: 80.0, missiles: 1,
            cargo: [0; NUM_GOODS], paid: [0; NUM_GOODS], hold: 0, drive: 0, laser: 0, shield: 0, scoop: false, telescope: false,
            visited: vec![0], sold: vec![], missions: vec![], taken: vec![], measured: vec![], sightings: vec![],
            story: Story::default(), facts: vec![], kills: 0, earned: 0, inverted: false, calm: false,
        }
    }
}
