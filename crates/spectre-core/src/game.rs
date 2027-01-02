//! Game profiles: the per-game configuration that makes SPECTRE modular.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::paths;

/// Profiles compiled into the binary. User profiles with the same id win.
const BUILT_IN: &[&str] = &[include_str!("../../../games/phasmophobia.toml")];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameProfile {
    pub id: String,
    pub name: String,
    /// Executable names that mean "the game is running".
    pub process_names: Vec<String>,
    #[serde(default)]
    pub glossary: Vec<String>,
    #[serde(default)]
    pub categories: Vec<Category>,
    #[serde(default)]
    pub category_rules: Vec<CategoryRule>,
    #[serde(default)]
    pub sources: Vec<DefaultSource>,
    pub identification: Option<Identification>,
    /// Other ways players write the game's names, which cannot be worked out
    /// from the wiki's spelling: short forms and old names.
    #[serde(default)]
    pub names: Vec<NameAliases>,
}

/// One name as the wiki spells it, and other ways players write it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NameAliases {
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Category {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryRule {
    pub category: String,
    #[serde(default)]
    pub wiki_categories: Vec<String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DefaultSource {
    Mediawiki {
        url: String,
        #[serde(default = "default_wiki_authority")]
        authority: String,
        #[serde(default)]
        exclude_titles: Vec<String>,
    },
    SteamNews {
        appid: u32,
        #[serde(default = "default_official_authority")]
        authority: String,
        category: Option<String>,
    },
}

fn default_wiki_authority() -> String {
    "wiki".into()
}

fn default_official_authority() -> String {
    "official".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Identification {
    /// What an entity is called in this game ("ghost").
    pub entity_noun: String,
    /// What a trait is called in this game ("evidence").
    pub trait_noun: String,
    pub entity_wiki_category: String,
    /// Wiki pages in the entity category that are not entities (an overview
    /// page, for instance), by title.
    #[serde(default)]
    pub non_entity_titles: Vec<String>,
    pub trait_selector: String,
    pub traits: Vec<Trait>,
    /// Traits an entity shows in addition to the ones listed on its page.
    #[serde(default)]
    pub always_shows: Vec<AlwaysShows>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlwaysShows {
    pub entity: String,
    #[serde(rename = "trait")]
    pub trait_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trait {
    pub name: String,
    /// Lower-case phrases a player might say for this trait.
    pub aliases: Vec<String>,
}

impl GameProfile {
    pub fn parse(text: &str) -> Result<Self> {
        let profile: GameProfile = toml::from_str(text)?;
        if profile.process_names.is_empty() {
            bail!("game profile '{}' lists no process names", profile.id);
        }
        for rule in &profile.category_rules {
            if let Some(pattern) = &rule.title {
                Regex::new(pattern)
                    .with_context(|| format!("category rule title pattern '{pattern}'"))?;
            }
        }
        Ok(profile)
    }

    /// Picks a knowledge category from a page title and its wiki categories.
    pub fn categorize(&self, title: &str, wiki_categories: &[String]) -> Option<String> {
        self.category_rules
            .iter()
            .find(|rule| {
                let by_category = rule.wiki_categories.iter().any(|wanted| {
                    wiki_categories
                        .iter()
                        .any(|have| have.replace('_', " ").eq_ignore_ascii_case(wanted))
                });
                // Patterns were validated in `parse`.
                let by_title = rule
                    .title
                    .as_deref()
                    .and_then(|pattern| Regex::new(pattern).ok())
                    .is_some_and(|re| re.is_match(title));
                by_category || by_title
            })
            .map(|rule| rule.category.clone())
    }

    pub fn category_name(&self, id: &str) -> Option<&str> {
        self.categories
            .iter()
            .find(|category| category.id == id)
            .map(|category| category.name.as_str())
    }
}

/// The profiles that loaded, and what went wrong with the ones that did not.
#[derive(Debug, Default)]
pub struct LoadedProfiles {
    /// Built-in profiles, then user ones overriding by id.
    pub profiles: Vec<GameProfile>,
    /// One line per profile (or folder) that could not be read, naming it.
    pub problems: Vec<String>,
}

/// Loads every profile on its own, so that a mistake in one file costs only
/// that file: the built-in games and the other user profiles keep working.
pub fn load_profiles() -> LoadedProfiles {
    let mut loaded = LoadedProfiles::default();
    for text in BUILT_IN {
        match GameProfile::parse(text) {
            Ok(profile) => loaded.profiles.push(profile),
            Err(err) => loaded
                .problems
                .push(format!("built-in game profile: {err:#}")),
        }
    }
    match paths::user_games_dir() {
        Ok(dir) => load_user_profiles(&dir, &mut loaded),
        Err(err) => loaded.problems.push(format!("user game profiles: {err:#}")),
    }
    loaded
}

fn load_user_profiles(dir: &Path, loaded: &mut LoadedProfiles) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            loaded
                .problems
                .push(format!("reading {}: {err}", dir.display()));
            return;
        }
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| match entry {
            Ok(entry) => Some(entry.path()),
            Err(err) => {
                loaded
                    .problems
                    .push(format!("reading {}: {err}", dir.display()));
                None
            }
        })
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("toml"))
        .collect();
    // Folder order is not defined; two user files with one id must not take
    // turns winning.
    files.sort();
    for path in files {
        let parsed = std::fs::read_to_string(&path)
            .map_err(anyhow::Error::from)
            .and_then(|text| GameProfile::parse(&text));
        match parsed {
            Ok(profile) => {
                // Only a profile that is valid replaces the one it overrides.
                loaded.profiles.retain(|existing| existing.id != profile.id);
                loaded.profiles.push(profile);
            }
            Err(err) => loaded
                .problems
                .push(format!("game profile {}: {err:#}", path.display())),
        }
    }
}

/// Every usable profile: built-in ones, then user ones overriding by id.
/// Profiles that cannot be read are left out and reported on standard error;
/// call [`load_profiles`] to get the problems instead.
pub fn all_profiles() -> Result<Vec<GameProfile>> {
    let loaded = load_profiles();
    for problem in &loaded.problems {
        eprintln!("skipped {problem}");
    }
    Ok(loaded.profiles)
}

pub fn load_profile(id: &str) -> Result<GameProfile> {
    all_profiles()?
        .into_iter()
        .find(|profile| profile.id == id)
        .with_context(|| format!("no game profile with id '{id}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_profiles_parse() {
        for text in BUILT_IN {
            GameProfile::parse(text).unwrap();
        }
    }

    #[test]
    fn categorizes_by_title_and_wiki_category() {
        let profile = GameProfile::parse(BUILT_IN[0]).unwrap();
        assert_eq!(
            profile.categorize("0.9.0.1", &[]).as_deref(),
            Some("updates")
        );
        assert_eq!(
            profile.categorize("Banshee", &["Ghosts".into()]).as_deref(),
            Some("ghosts")
        );
        assert_eq!(profile.categorize("Potato", &[]), None);
    }

    #[test]
    fn the_built_in_profile_names_the_pages_that_are_not_entities() {
        let profile = GameProfile::parse(BUILT_IN[0]).unwrap();
        assert_eq!(
            profile.identification.unwrap().non_entity_titles,
            vec!["Ghost", "Ghost Model"]
        );
    }

    #[test]
    fn the_built_in_profile_names_the_short_forms_players_use() {
        let profile = GameProfile::parse(BUILT_IN[0]).unwrap();
        let tanglewood = profile
            .names
            .iter()
            .find(|entry| entry.name == "6 Tanglewood Drive")
            .unwrap();
        assert_eq!(tanglewood.aliases, vec!["tanglewood"]);
    }

    #[test]
    fn a_profile_without_names_has_none() {
        let profile = GameProfile::parse(OTHER_GAME).unwrap();
        assert!(profile.names.is_empty());
    }

    fn built_in_only() -> LoadedProfiles {
        LoadedProfiles {
            profiles: vec![GameProfile::parse(BUILT_IN[0]).unwrap()],
            problems: Vec::new(),
        }
    }

    fn temp_games_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("spectre-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const OTHER_GAME: &str = "id = \"other\"\nname = \"Other\"\nprocess_names = [\"other.exe\"]\n";

    #[test]
    fn a_bad_user_profile_is_skipped_and_reported() {
        let dir = temp_games_dir();
        std::fs::write(dir.join("broken.toml"), "id = \"broken").unwrap();
        std::fs::write(dir.join("other.toml"), OTHER_GAME).unwrap();
        std::fs::write(dir.join("notes.txt"), "not a profile").unwrap();
        let mut loaded = built_in_only();
        load_user_profiles(&dir, &mut loaded);
        let ids: Vec<_> = loaded.profiles.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["phasmophobia", "other"]);
        assert_eq!(loaded.problems.len(), 1);
        assert!(loaded.problems[0].contains("broken.toml"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_bad_override_leaves_the_built_in_game_in_place() {
        let dir = temp_games_dir();
        // Parses as TOML but is not a usable profile: no process names.
        std::fs::write(
            dir.join("phasmophobia.toml"),
            "id = \"phasmophobia\"\nname = \"Mine\"\nprocess_names = []\n",
        )
        .unwrap();
        let mut loaded = built_in_only();
        load_user_profiles(&dir, &mut loaded);
        assert_eq!(loaded.profiles.len(), 1);
        assert_eq!(loaded.profiles[0].name, "Phasmophobia");
        assert_eq!(loaded.problems.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_valid_user_profile_still_overrides_the_built_in_one() {
        let dir = temp_games_dir();
        std::fs::write(
            dir.join("phasmophobia.toml"),
            "id = \"phasmophobia\"\nname = \"Mine\"\nprocess_names = [\"p.exe\"]\n",
        )
        .unwrap();
        let mut loaded = built_in_only();
        load_user_profiles(&dir, &mut loaded);
        assert_eq!(loaded.profiles.len(), 1);
        assert_eq!(loaded.profiles[0].name, "Mine");
        assert!(loaded.problems.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_games_folder_keeps_the_built_in_games() {
        let dir = temp_games_dir().join("gone");
        let mut loaded = built_in_only();
        load_user_profiles(&dir, &mut loaded);
        assert_eq!(loaded.profiles.len(), 1);
        assert_eq!(loaded.problems.len(), 1);
    }
}
