use std::fs;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use serde_json::json;
use tempfile::TempDir;

use super::*;
use crate::bot_rules::MAX_RULES_PER_ANSWER;
use crate::bot_store::StartRules;
use crate::dialog::tests::agent;
use crate::workflow::create::tests::TestMux;

const CHAT: &str = "%7";
const LINT: &str = "gh workflow run lint.yml";
const NOW: u64 = 1_000;

struct Desk {
    root: TempDir,
    store: BotStore,
    id: String,
    mux: TestMux,
}

fn screen(command: &str) -> String {
    format!(
        "────────\n Bash command\n╌╌╌\n {command}\n╌╌╌\n\n Do you want to proceed?\n   1. Yes\n   \
         2. Yes, and don't ask again\n   3. No\n\n esc to cancel\n"
    )
}

impl Desk {
    fn asking(command: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("harbor");
        fs::create_dir(&repo).unwrap();
        crate::test_support::init_repo(&repo);
        let store = BotStore::new(&root.path().join("state"));
        let repos = [repo.to_str().unwrap().to_string()];
        let bot = store.create("coach", "Review", &repos, StartRules::default());
        let id = bot.unwrap().id;
        let mux = TestMux::default();
        mux.set_pane_bot_chat(CHAT, &id, None).unwrap();
        let desk = Self {
            root,
            store,
            id,
            mux,
        };
        desk.ask(command);
        desk
    }

    fn folder(&self) -> PathBuf {
        self.root.path().join("harbor").canonicalize().unwrap()
    }

    fn ask(&self, command: &str) {
        self.ask_in(command, self.folder(), None);
    }

    fn ask_in(&self, command: &str, cwd: PathBuf, turn: Option<TurnFrom>) {
        let question = AskedQuestion {
            pane_id: CHAT.to_string(),
            session_id: None,
            asked_at: NOW,
            tool: "Bash".to_string(),
            input: json!({"command": command}),
            cwd,
            turn,
        };
        bot_question::forget(&self.store, CHAT, None).unwrap();
        bot_question::remember(&self.store, &self.id, question).unwrap();
        *self.mux.screen.lock().unwrap() = Some(screen(command));
    }

    fn dialog(&self) -> Dialog {
        dialog::read(&self.mux, &agent()).unwrap()
    }

    fn offer(&self) -> Option<Offer> {
        offer(&self.mux, &self.store, &self.id, &agent(), &self.dialog())
    }

    fn press_at(&self, card: &CardAnswer, now: u64) -> Result<Option<Saved>, NotAnswered> {
        let seen = self.dialog();
        answer(&self.mux, &self.store, &self.id, &agent(), &seen, card, now)
    }

    fn press(&self, card: &CardAnswer) -> Result<Option<Saved>, NotAnswered> {
        self.press_at(card, NOW)
    }

    fn always(&self) -> CardAnswer {
        CardAnswer::AlwaysAllow(always_rule(LINT, self.folder()))
    }

    fn rules(&self) -> Vec<Rule> {
        self.store.load(&self.id).unwrap().rules
    }

    fn add_rules(&self, rules: impl IntoIterator<Item = Rule>) {
        let change = |saved: &mut Vec<Rule>| {
            saved.extend(rules);
            Ok(())
        };
        self.store.change_rules(&self.id, change).unwrap();
    }

    fn keys(&self) -> Vec<String> {
        let typed = self.mux.typed.lock().unwrap();
        typed.iter().map(|(_, key)| key.clone()).collect()
    }
}

fn saved_rule(at: usize, added_at: u64) -> Rule {
    Rule {
        id: format!("r{at}"),
        answer: RuleAnswer::AlwaysAllow,
        covers: Covers::starts_with(&format!("gh run view {at}")).unwrap(),
        place: Place::Everywhere,
        added_at,
        added_by: AddedBy::Person,
    }
}

fn always_rule(command: &str, folder: PathBuf) -> Rule {
    Rule {
        id: String::new(),
        covers: Covers::Exactly(ToolUse::of("Bash", &json!({"command": command}))),
        place: Place::Folder(folder),
        added_by: AddedBy::Button,
        ..saved_rule(0, 0)
    }
}

fn asks_first(words: &str) -> Rule {
    Rule {
        answer: RuleAnswer::AskFirst,
        covers: Covers::starts_with(words).unwrap(),
        ..saved_rule(0, NOW)
    }
}

#[test]
fn allow_once_and_deny_send_their_key_and_save_nothing() {
    for (card, key) in [(CardAnswer::AllowOnce, "1"), (CardAnswer::Deny, "3")] {
        let desk = Desk::asking(LINT);
        assert_eq!(desk.press(&card), Ok(None));
        assert_eq!(desk.keys(), [key]);
        assert!(desk.rules().is_empty());
    }
}

#[test]
fn always_allow_saves_one_narrow_rule_and_sends_the_one_time_yes() {
    let desk = Desk::asking(LINT);
    let saved = desk.press(&desk.always()).unwrap().unwrap();

    assert_eq!(desk.keys(), ["1"]);
    assert_eq!(desk.rules(), std::slice::from_ref(&saved.rule));
    assert_eq!((saved.count, saved.replaced), (1, None));
    let rule = saved.rule;
    assert_eq!(rule.covers.to_string(), LINT);
    assert_eq!(rule.place, Place::Folder(desk.folder()));
    assert_eq!((rule.added_at, rule.added_by), (NOW, AddedBy::Button));

    desk.ask(LINT);
    assert_eq!(desk.offer(), None);
    let other = "gh workflow run lint.yml --ref main";
    desk.ask(other);
    let offered = Offer::Always(always_rule(other, desk.folder()));
    assert_eq!(desk.offer(), Some(offered));
    desk.ask_in(LINT, desk.root.path().to_path_buf(), None);
    assert!(matches!(desk.offer(), Some(Offer::Always(_))));
}

#[test]
fn a_full_list_loses_its_oldest_allow_rule() {
    let desk = Desk::asking(LINT);
    let oldest = MAX_RULES_PER_ANSWER / 2;
    desk.add_rules([asks_first("gh pr merge")]);
    desk.add_rules((1..=MAX_RULES_PER_ANSWER).map(|at| {
        let added_at = if at == oldest { 1 } else { NOW - 1 };
        saved_rule(at, added_at)
    }));

    let saved = desk.press(&desk.always()).unwrap().unwrap();

    assert_eq!(saved.count, MAX_RULES_PER_ANSWER);
    let gone = saved.replaced.unwrap();
    assert_eq!(gone.id, format!("r{oldest}"));
    let rules = desk.rules();
    assert_eq!(rules.len(), MAX_RULES_PER_ANSWER + 1);
    assert!(!rules.contains(&gone));
    assert!(rules.contains(&saved.rule));
}

#[test]
fn a_question_that_no_rule_may_cover_says_why() {
    let first = asks_first("gh pr merge");
    let cases = [
        (
            "gh pr merge 12 --squash",
            None,
            Offer::AsksFirst(first.clone()),
        ),
        ("rm -r dist", None, Offer::Deletes),
        ("bash deploy.sh", None, Offer::NoRule),
        (LINT, Some(TurnFrom::Bot), Offer::BotMessage),
    ];
    for (command, turn, expected) in cases {
        let desk = Desk::asking(command);
        desk.add_rules([first.clone()]);
        desk.ask_in(command, desk.folder(), turn);
        assert_eq!(desk.offer(), Some(expected), "{command}");
        assert_eq!(
            desk.press(&desk.always()),
            Err(NotAnswered::NotCoverable),
            "{command}"
        );
        assert!(desk.keys().is_empty(), "{command}");
        assert_eq!(desk.rules(), std::slice::from_ref(&first), "{command}");
    }
}

#[test]
fn a_turn_that_a_person_or_an_update_started_can_be_always_allowed() {
    let desk = Desk::asking(LINT);
    for turn in [None, Some(TurnFrom::Person), Some(TurnFrom::Update)] {
        desk.ask_in(LINT, desk.folder(), turn);
        let offered = Offer::Always(always_rule(LINT, desk.folder()));
        assert_eq!(desk.offer(), Some(offered), "{turn:?}");
    }
}

#[test]
fn a_rule_that_is_too_long_is_not_offered() {
    let long = format!("echo {}", "a".repeat(bot_rules::MAX_RULE_CHARS));
    assert_eq!(Desk::asking(&long).offer(), Some(Offer::NoRule));
}

#[test]
fn without_a_record_of_the_question_there_is_no_offer() {
    let desk = Desk::asking(LINT);
    bot_question::forget(&desk.store, CHAT, None).unwrap();
    assert_eq!(desk.offer(), None);
    assert_eq!(desk.press(&desk.always()), Err(NotAnswered::NotCoverable));
    assert_eq!(desk.press(&CardAnswer::AllowOnce), Ok(None));
    assert_eq!(desk.keys(), ["1"]);
}

#[test]
fn a_question_that_changed_saves_and_sends_nothing() {
    let desk = Desk::asking(LINT);
    let seen = desk.dialog();
    let read = desk.always();
    let press =
        |card: &CardAnswer| answer(&desk.mux, &desk.store, &desk.id, &agent(), &seen, card, NOW);
    desk.ask("npm publish");
    for card in [CardAnswer::AllowOnce, desk.always(), CardAnswer::Deny] {
        assert_eq!(press(&card), Err(NotAnswered::Changed));
    }
    desk.ask_in(LINT, desk.root.path().to_path_buf(), None);
    assert_eq!(press(&read), Err(NotAnswered::Changed));
    assert!(desk.keys().is_empty());
    assert!(desk.rules().is_empty());
}

#[test]
fn a_second_press_before_the_screen_redraws_sends_nothing() {
    let desk = Desk::asking(LINT);
    desk.press(&desk.always()).unwrap();
    for card in [CardAnswer::AllowOnce, desk.always(), CardAnswer::Deny] {
        assert_eq!(desk.press(&card), Err(NotAnswered::Changed));
    }
    assert_eq!(desk.keys(), ["1"]);
    assert_eq!(desk.rules().len(), 1);

    desk.ask(LINT);
    assert_eq!(desk.press(&CardAnswer::AllowOnce), Ok(None));
    assert_eq!(desk.keys(), ["1", "1"]);
}

#[test]
fn a_rule_that_can_not_be_saved_sends_nothing() {
    let desk = Desk::asking(LINT);
    let record = desk.store.dir(&desk.id).join("bot.json");
    let seen = desk.dialog();
    let kept = fs::read_to_string(&record).unwrap();
    fs::write(&record, "{").unwrap();

    let card = desk.always();
    let pressed = answer(
        &desk.mux,
        &desk.store,
        &desk.id,
        &agent(),
        &seen,
        &card,
        NOW,
    );

    assert!(
        matches!(pressed, Err(NotAnswered::NotSaved(_))),
        "{pressed:?}"
    );
    assert!(desk.keys().is_empty());
    fs::write(&record, kept).unwrap();
    assert!(desk.press(&card).unwrap().is_some());
}

#[test]
fn a_saved_rule_stays_when_the_answer_can_not_be_sent() {
    let desk = Desk::asking(LINT);
    desk.mux.fail_send_keys.store(true, Ordering::SeqCst);

    let pressed = desk.press(&desk.always());

    let Err(NotAnswered::SavedNotSent(saved, reason)) = pressed else {
        panic!("{pressed:?}");
    };
    assert_eq!(reason, "send-keys failed");
    assert_eq!(desk.rules(), [saved.rule]);
    desk.mux.fail_send_keys.store(false, Ordering::SeqCst);
    assert_eq!(desk.press(&CardAnswer::AllowOnce), Ok(None));
}

#[test]
fn a_question_stays_open_however_long_nobody_answers() {
    let desk = Desk::asking(LINT);
    let days_later = NOW + 30 * 24 * 60 * 60;
    let saved = desk.press_at(&desk.always(), days_later).unwrap();
    assert_eq!(saved.unwrap().rule.added_at, days_later);
}

#[test]
fn a_key_from_the_web_and_the_card_answer_a_question_once() {
    let desk = Desk::asking(LINT);
    let seen = desk.dialog();
    let press = |pane_id: &str, seen: Option<&Dialog>| {
        let press = || desk.mux.send_key(pane_id, "1");
        press_once_in_chat(&desk.mux, &desk.store, pane_id, seen, press)
    };
    assert_eq!(press(CHAT, Some(&seen)), Ok(()));
    assert_eq!(press(CHAT, Some(&seen)), Err(NotAnswered::Changed));
    let now = now_unix_secs();
    assert_eq!(
        desk.press_at(&desk.always(), now),
        Err(NotAnswered::Changed)
    );
    assert!(desk.rules().is_empty());
    assert_eq!(desk.keys(), ["1"]);

    assert_eq!(press(CHAT, None), Ok(()));
    assert_eq!(press("%8", Some(&seen)), Ok(()));
    assert_eq!(press("%8", Some(&seen)), Ok(()));
}
