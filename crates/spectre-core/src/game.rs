//! Game profiles: the per-game configuration that makes SPECTRE modular.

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

/// Every known profile: built-in ones, then user ones overriding by id.
pub fn all_profiles() -> Result<Vec<GameProfile>> {
    let mut profiles = Vec::new();
    for text in BUILT_IN {
        profiles.push(GameProfile::parse(text).context("built-in game profile")?);
    }
    let dir = paths::user_games_dir()?;
    for entry in std::fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("toml") {
            continue;
        }
        let text = std::fs::read_to_string(&path)?;
        let profile = GameProfile::parse(&text)
            .with_context(|| format!("game profile {}", path.display()))?;
        profiles.retain(|existing: &GameProfile| existing.id != profile.id);
        profiles.push(profile);
    }
    Ok(profiles)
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
}
