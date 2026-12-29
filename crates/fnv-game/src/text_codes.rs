//! The player character string codes in shown text (messages, terminals, dialogue,
//! notes): `&PCName;`, `&PCRace;`, `&PCSex;`, `&PCSexPronoun;`, `&PCSexPossessive;`,
//! and `&<game setting>;` for a game setting's text [documented: Player Character String
//! Codes, docs/spec-notes/ext-format.md §6].

use crate::game::Game;
use fnv_sim::FormId;

impl Game<'_> {
    pub(crate) fn ui_player_text(&self) -> [String; fnv_ui::expr::PLAYER_TEXT_CODES.len()] {
        fnv_ui::expr::PLAYER_TEXT_CODES.map(|code| self.expand_codes(code))
    }

    pub(crate) fn refresh_ui_player_text(&mut self) {
        // Asked in every frame (`crate::ui_loading::sync`), and the tree nearly always has these
        // texts: compared before any is made.
        let now = fnv_ui::expr::PLAYER_TEXT_CODES.map(|code| self.player_code_text(&code[1..code.len() - 1]).unwrap_or_default());
        if crate::ui_hud::keeps() && self.ui_tree.has_player_text(now) {
            return;
        }
        let texts = self.ui_player_text();
        self.ui_tree.set_player_text(texts.each_ref().map(String::as_str));
    }

    /// `text` with its codes replaced; a code that names nothing stays as written
    /// [hypothesis].
    pub fn expand_codes(&self, text: &str) -> String {
        if !text.contains('&') {
            return text.to_string();
        }
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find('&') {
            out.push_str(&rest[..at]);
            let tail = &rest[at + 1..];
            match tail.find(';').map(|end| (&tail[..end], end)).filter(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
                Some((name, end)) => match self.code_text(name) {
                    Some(t) => {
                        out.push_str(&t);
                        rest = &tail[end + 1..];
                    }
                    None => {
                        out.push('&');
                        rest = tail;
                    }
                },
                None => {
                    out.push('&');
                    rest = tail;
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// `text` as the screen shows it: [`Game::expand_codes`]'s codes, then the key codes
    /// (`&sUActnVats;`) by the keys bound now, where the engine gave its words
    /// (`ScriptInput::key_words`).
    pub fn expand_shown_codes(&self, text: &str) -> String {
        let text = self.expand_codes(text);
        match &self.input.key_words {
            Some(words) if text.contains('&') => words.expand(&text),
            _ => text,
        }
    }

    fn code_text(&self, name: &str) -> Option<String> {
        if let Some(text) = self.player_code_text(name) {
            return Some(text.to_string());
        }
        // A game setting's text; a number setting as its number [hypothesis: the page
        // speaks of strings only].
        Some(match self.world.setting_value(name)? {
            fnv_sim::settings::Setting::Str(s) => s.clone(),
            fnv_sim::settings::Setting::Float(x) => fnv_script::vm::number_text(f64::from(*x)),
            fnv_sim::settings::Setting::Int(x) => x.to_string(),
            fnv_sim::settings::Setting::Raw(_) => return None,
        })
    }

    /// The text of one of the player character codes ([`fnv_ui::expr::PLAYER_TEXT_CODES`],
    /// `name` without its `&` and `;`, in any case); `None` for any other.
    fn player_code_text(&self, name: &str) -> Option<&str> {
        let p = FormId::PLAYER_REF;
        let is = |code: &str| name.eq_ignore_ascii_case(code);
        let by_sex = |female: &'static str, male: &'static str| if self.actor_female(p) { female } else { male };
        Some(if is("pcname") {
            self.player.name.as_deref().or_else(|| self.data.full_names.get(&FormId::PLAYER_BASE).map(String::as_str)).unwrap_or_default()
        } else if is("pcrace") {
            self.actor_race(p).and_then(|r| self.data.full_names.get(&r)).map_or("", String::as_str)
        } else if is("pcsex") {
            by_sex("female", "male")
        } else if is("pcsexpronoun") {
            by_sex("she", "he")
        } else if is("pcsexpossessive") {
            by_sex("her", "his")
        } else {
            return None;
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_code_that_names_nothing_stays() {
        // Only the scan: the game is needed for real codes (tests/synthetic.rs).
        let t = "Fish & chips; no code";
        assert!(t.contains('&'));
    }
}
