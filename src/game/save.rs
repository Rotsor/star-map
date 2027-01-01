//! Where the game is saved: in a file next to the other files of the app, or in the browser.

use super::galaxy::Galaxy;
use super::player::Player;

pub struct Store {
    #[cfg(not(target_arch = "wasm32"))]
    path: Option<std::path::PathBuf>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Store {
    pub fn new(data_root: Option<&std::path::Path>) -> Self {
        Self { path: data_root.map(|p| p.join("game.json")) }
    }

    fn read(&self) -> Option<String> {
        std::fs::read_to_string(self.path.as_ref()?).ok()
    }

    fn write(&self, text: &str) -> Result<(), String> {
        let Some(path) = &self.path else { return Ok(()) };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // So that a crash cannot leave half a file.
        let new = path.with_extension("json.new");
        std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, path)).map_err(|e| e.to_string())
    }
}

#[cfg(target_arch = "wasm32")]
impl Store {
    pub fn new() -> Self {
        Self {}
    }

    fn storage() -> Option<web_sys::Storage> {
        web_sys::window()?.local_storage().ok()?
    }

    fn read(&self) -> Option<String> {
        Self::storage()?.get_item("star_map_game").ok()?
    }

    fn write(&self, text: &str) -> Result<(), String> {
        let storage = Self::storage().ok_or("The browser refuses to store anything")?;
        storage.set_item("star_map_game", text).map_err(|_| "The browser refuses to store anything".to_string())
    }
}

impl Store {
    /// The saved game. None if there is none, or if it cannot be read.
    pub fn load(&self, galaxy: &Galaxy) -> Option<Player> {
        let mut saved = serde_json::from_str(&self.read()?).ok()?;
        galaxy.update_ids(&mut saved);
        let mut player: Player = serde_json::from_value(saved).ok()?;
        let mut seen = std::collections::HashSet::new();
        player.visited.retain(|&id| seen.insert(id));
        (player.version == Player::default().version && player.fuel.is_finite() && player.hull.is_finite()).then_some(player)
    }

    pub fn save(&self, player: &Player) -> Result<(), String> {
        self.write(&serde_json::to_string(player).map_err(|e| e.to_string())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_a_saved_game_comes_back_and_garbage_does_not_hurt() {
        let dir = std::env::temp_dir().join(format!("star-map-game-{}", std::process::id()));
        let g = crate::game::galaxy::tests::galaxy();
        let store = Store::new(Some(&dir));
        assert!(store.load(&g).is_none());
        let player = Player { cash: 1234, visited: vec![0, 5_853_498_713_190_525_696], ..Default::default() };
        store.save(&player).unwrap();
        store.save(&player).unwrap();
        assert_eq!(store.load(&g), Some(player));
        // Until 2026-12-31, the place was named after the fainter star of the two.
        let (old, new) = (1_237_090_738_916_392_832, 1_237_090_738_916_392_704);
        store.save(&Player { at: old, visited: vec![0, old, new], measured: vec![(old, 0.1)], ..Default::default() }).unwrap();
        let moved = store.load(&g).unwrap();
        assert_eq!((moved.at, moved.visited, moved.measured), (new, vec![0, new], vec![(new, 0.1)]));
        std::fs::write(dir.join("game.json"), "{\"cash\": 5}").unwrap();
        assert_eq!(store.load(&g).unwrap().cash, 5);
        std::fs::write(dir.join("game.json"), "{nonsense").unwrap();
        assert!(store.load(&g).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
