//! What modules and the person here put over this PC's screen
//! (docs/OVERLAYS.md): text, a picture or a colour. Nothing here draws; the
//! eef tray asks what to show and draws it in windows that let every click
//! through. A module needs a yes first, its name stands beside what it shows,
//! and one key hides everything.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub const COMMAND_PATH: &str = "/api/v1/overlays";
/// At a time, for each module and for the person here.
const MAX_EACH: usize = 8;
/// All of them together, so that the tray reads them in one answer.
const MAX_BYTES: usize = 900 * 1024;
/// Stands beside what the coordinator shows; no module has such an id.
const COORDINATOR: &str = "coordinator";
const MAX_TEXT: usize = 1000;
const MAX_SIDE: u32 = 1024;
const MAX_SECONDS: u64 = 24 * 3600;
const SHORT: u64 = 10;
/// How long modules and the coordinator show nothing after the person hid everything.
const QUIET: Duration = Duration::from_secs(600);
/// How long the tray waits for something new.
const WAIT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Place {
    TopLeft,
    Top,
    TopRight,
    Left,
    Middle,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

/// A picture as plain colours, so that nothing has to be decoded: 4 bytes for
/// each point, red, green, blue and opacity, from the top left, as base64.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, clap::Args)]
#[serde(deny_unknown_fields)]
pub struct Item {
    /// Showing something under the same name again replaces it.
    #[arg(long, default_value = "overlay")]
    #[serde(default = "one_name")]
    pub name: String,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Such as #ffffff.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_color: Option<String>,
    /// Height of the letters, 10 to 400.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_size: Option<u32>,
    /// A colour behind it, such as #ffd9a0. Alone it fills the screen.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    /// How much of the screen the colour hides, 1 to 100 percent.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<u32>,
    /// A picture file on this PC.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<PathBuf>,
    #[arg(skip)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixels: Option<Pixels>,
    /// Where it goes, as large as it is.
    #[arg(long, value_enum)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    /// Or the part of the screen it covers, in percent: left,top,width,height.
    #[arg(long, value_delimiter = ',')]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<Vec<f64>>,
    /// How long; 10 seconds when left out, at most a day.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u64>,
}

fn one_name() -> String {
    "overlay".into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, clap::Subcommand)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Show something over the screen.
    Show(Box<Item>),
    /// Take away what was shown under this name.
    Hide {
        #[arg(default_value = "overlay")]
        #[serde(default = "one_name")]
        name: String,
    },
    /// Take away everything, also what modules show; they show nothing new
    /// for ten minutes.
    HideAll {},
    /// What is over the screen now.
    List {
        /// Wait until something changed since this revision.
        #[arg(skip)]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<u64>,
    },
}

/// Who asks: a module (its id), the person here, or the coordinator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By<'a> {
    Module(&'a str),
    Person,
    Coordinator,
}

fn colour(text: &str) -> bool {
    text.strip_prefix('#')
        .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

impl Item {
    fn check(&self, by: By) -> Result<()> {
        ensure!(
            (1..=64).contains(&self.name.len()) && !self.name.chars().any(char::is_control),
            "a name has 1 to 64 characters"
        );
        ensure!(
            self.text.as_ref().is_some_and(|t| !t.trim().is_empty())
                || self.fill.is_some()
                || self.picture.is_some()
                || self.pixels.is_some(),
            "give a text, a fill or a picture"
        );
        ensure!(
            self.text
                .as_ref()
                .is_none_or(|t| t.chars().count() <= MAX_TEXT),
            "a text has at most {MAX_TEXT} characters"
        );
        for given in [&self.text_color, &self.fill].into_iter().flatten() {
            ensure!(colour(given), "a colour looks like #ffd9a0");
        }
        ensure!(
            self.text_size.is_none_or(|n| (10..=400).contains(&n)),
            "text_size is 10 to 400"
        );
        ensure!(
            self.opacity.is_none_or(|n| (1..=100).contains(&n)),
            "opacity is 1 to 100"
        );
        ensure!(
            self.seconds.is_none_or(|n| (1..=MAX_SECONDS).contains(&n)),
            "seconds is 1 to {MAX_SECONDS}"
        );
        ensure!(
            self.place.is_none() || self.area.is_none(),
            "give a place or an area, not both"
        );
        if let Some(area) = &self.area {
            let [left, top, width, height] = area[..] else {
                bail!("an area is left,top,width,height")
            };
            ensure!(
                area.iter().all(|n| (0.0..=100.0).contains(n))
                    && width >= 1.0
                    && height >= 1.0
                    && left + width <= 100.0
                    && top + height <= 100.0,
                "an area lies within the screen, in percent"
            );
        }
        if let Some(pixels) = &self.pixels {
            use base64::Engine;
            ensure!(
                (1..=MAX_SIDE).contains(&pixels.width) && (1..=MAX_SIDE).contains(&pixels.height),
                "a picture has at most {MAX_SIDE} by {MAX_SIDE} points"
            );
            ensure!(pixels.rgba.len() <= MAX_BYTES, "the picture is too large");
            let bytes = base64::engine::general_purpose::STANDARD.decode(&pixels.rgba);
            ensure!(
                bytes.is_ok_and(|b| b.len() == (pixels.width * pixels.height * 4) as usize),
                "rgba is base64 of 4 bytes for each point"
            );
        }
        // A file would be opened by the tray, outside a module's sandbox, and
        // a path from another PC could name a third one.
        ensure!(
            self.picture.is_none() || by == By::Person,
            "a picture file is only for the person at this PC; send pixels"
        );
        Ok(())
    }
}

struct Shown {
    by: Option<String>,
    item: Item,
    bytes: usize,
    until: Instant,
}

#[derive(Default)]
struct Board {
    shown: Vec<Shown>,
    quiet_until: Option<Instant>,
}

impl Board {
    fn quiet(&self) -> Option<Duration> {
        self.quiet_until
            .and_then(|until| until.checked_duration_since(Instant::now()))
    }
}

pub struct Overlays {
    board: Mutex<Board>,
    changed: watch::Sender<u64>,
}

impl Default for Overlays {
    fn default() -> Self {
        Self {
            board: Mutex::default(),
            // Not one, so that a tray sees that eefn started again.
            changed: watch::Sender::new(crate::protocol::now_ms()),
        }
    }
}

/// While a module's program runs; what it showed goes when it ends.
pub struct Line(Arc<Overlays>, String);
impl Drop for Line {
    fn drop(&mut self) {
        self.0.gone(&self.1);
    }
}

impl Overlays {
    fn lock(&self) -> MutexGuard<'_, Board> {
        self.board
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn tell(&self) {
        self.changed.send_modify(|revision| *revision += 1);
    }

    pub fn open(self: &Arc<Self>, module: &str) -> Line {
        Line(self.clone(), module.to_owned())
    }

    /// Take away what a module shows: it ended, or may not any more.
    pub fn gone(&self, module: &str) {
        self.keep(|shown| shown.by.as_deref() != Some(module));
    }

    /// Take away what modules show that may not any more. The command line
    /// changes that in a file, so the tray's next question finds out.
    pub fn only(&self, may: impl Fn(&str) -> bool) {
        self.keep(|shown| match shown.by.as_deref() {
            None | Some(COORDINATOR) => true,
            Some(module) => may(module),
        });
    }

    /// Keep only these; whether any went.
    fn keep(&self, which: impl Fn(&Shown) -> bool) -> bool {
        let mut board = self.lock();
        let before = board.shown.len();
        board.shown.retain(which);
        let went = board.shown.len() != before;
        drop(board);
        if went {
            self.tell();
        }
        went
    }

    pub fn show(&self, by: By, item: Item) -> Result<Value> {
        item.check(by)?;
        let from = match by {
            By::Module(id) => Some(id.to_owned()),
            By::Coordinator => Some(COORDINATOR.to_owned()),
            By::Person => None,
        };
        let bytes = serde_json::to_vec(&item)?.len();
        let seconds = item.seconds.unwrap_or(SHORT);
        let mut board = self.lock();
        if from.is_some() {
            if let Some(left) = board.quiet() {
                bail!(
                    "the person at this PC hid everything; it can show something again in {} minutes",
                    left.as_secs() / 60 + 1
                )
            }
        } else {
            board.quiet_until = None;
        }
        let now = Instant::now();
        let same = |shown: &Shown| shown.by == from && shown.item.name == item.name;
        let others = || board.shown.iter().filter(|s| s.until > now && !same(s));
        ensure!(
            others().filter(|s| s.by == from).count() < MAX_EACH,
            "at most {MAX_EACH} at a time"
        );
        ensure!(
            others().map(|s| s.bytes).sum::<usize>() + bytes <= MAX_BYTES,
            "that is too much to show at a time"
        );
        // In its old place, so that the others stay where they are.
        let at = board.shown.iter().position(same);
        let shown = Shown {
            by: from,
            item,
            bytes,
            until: now + Duration::from_secs(seconds),
        };
        match at {
            Some(at) => board.shown[at] = shown,
            None => board.shown.push(shown),
        }
        drop(board);
        self.tell();
        Ok(json!({"shown": true, "seconds": seconds}))
    }

    pub fn hide(&self, by: By, name: &str) -> Value {
        let from = match by {
            By::Module(id) => Some(id),
            By::Coordinator => Some(COORDINATOR),
            By::Person => None,
        };
        json!({"hidden": self.keep(|s| s.by.as_deref() != from || s.item.name != name)})
    }

    fn list(&self) -> (Value, Duration) {
        let now = Instant::now();
        let mut board = self.lock();
        board.shown.retain(|shown| shown.until > now);
        let next = board.shown.iter().map(|shown| shown.until - now).min();
        let shown = board
            .shown
            .iter()
            .map(|shown| json!({"by": shown.by, "item": shown.item}))
            .collect::<Vec<_>>();
        // Read while the board is held, so it fits what is listed.
        let revision = *self.changed.borrow();
        (
            json!({"schema_version":1,"report_type":"overlays","success":true,
                "revision":revision,"quiet":board.quiet().is_some(),"overlays":shown}),
            next.unwrap_or(WAIT).min(WAIT),
        )
    }

    /// `by` is the person here or the coordinator; a module asks on its line.
    pub async fn execute(&self, by: By<'_>, action: Action) -> Result<Value> {
        let mut report = match action {
            Action::Show(item) => self.show(by, *item)?,
            Action::Hide { name } => self.hide(by, &name),
            Action::HideAll {} => {
                self.lock().quiet_until = Some(Instant::now() + QUIET);
                json!({"hidden": self.keep(|_| false)})
            }
            Action::List { after } => {
                let mut changed = self.changed.subscribe();
                let (report, next) = self.list();
                if after != report["revision"].as_u64() {
                    return Ok(report);
                }
                // The end of one's time is a change too.
                let _ = tokio::time::timeout(next, changed.changed()).await;
                return Ok(self.list().0);
            }
        };
        report["schema_version"] = json!(1);
        report["report_type"] = json!("overlay");
        report["success"] = json!(true);
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(value: Value) -> Item {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn what_is_asked_for_is_checked() {
        let check = |value| item(value).check(By::Module("someone.one"));
        for good in [
            json!({"text": "3 minutes left", "place": "top-right", "text_size": 40}),
            json!({"fill": "#ffd9a0", "opacity": 70, "area": [50, 0, 50, 50], "seconds": 3600}),
            json!({"pixels": {"width": 1, "height": 1, "rgba": "AAAA/w=="}}),
        ] {
            check(good.clone()).unwrap_or_else(|e| panic!("{good}: {e}"));
        }
        for bad in [
            json!({}),
            json!({"text": " "}),
            json!({"text": "x".repeat(MAX_TEXT + 1)}),
            json!({"fill": "red"}),
            json!({"text": "x", "opacity": 0}),
            json!({"text": "x", "seconds": MAX_SECONDS + 1}),
            json!({"text": "x", "area": [50, 0, 60, 50]}),
            json!({"text": "x", "area": [0, 0, 50]}),
            json!({"text": "x", "area": [0, 0, 50, 50], "place": "top"}),
            json!({"pixels": {"width": 2, "height": 1, "rgba": "AAAA/w=="}}),
            json!({"picture": "C:\\somewhere\\a.png"}),
        ] {
            assert!(check(bad.clone()).is_err(), "{bad}");
        }
        item(json!({"picture": "a.png"})).check(By::Person).unwrap();
        assert!(
            item(json!({"picture": "a.png"}))
                .check(By::Coordinator)
                .is_err()
        );
    }

    #[tokio::test]
    async fn it_shows_until_its_time_or_its_program_ends() {
        let all = Arc::new(Overlays::default());
        let one = By::Module("someone.one");
        let names = |list: Value| {
            let list = list["overlays"].as_array().unwrap().clone();
            list.iter()
                .map(|o| format!("{} {}", o["by"], o["item"]["name"]))
                .collect::<Vec<_>>()
        };
        let line = all.open("someone.one");
        all.show(one, item(json!({"name": "a", "text": "1"})))
            .unwrap();
        all.show(By::Person, item(json!({"name": "a", "text": "2"})))
            .unwrap();
        all.show(one, item(json!({"name": "a", "text": "3"})))
            .unwrap();
        let (list, _) = all.list();
        assert_eq!(list["overlays"][0]["item"]["text"], "3");
        assert_eq!(names(list), [r#""someone.one" "a""#, r#"null "a""#]);
        for n in 1..MAX_EACH {
            all.show(one, item(json!({"name": n.to_string(), "text": "x"})))
                .unwrap();
        }
        assert!(
            all.show(one, item(json!({"name": "more", "text": "x"})))
                .is_err()
        );
        all.only(|_| true);
        assert_eq!(all.list().0["overlays"].as_array().unwrap().len(), 9);
        // One module cannot take away what another shows.
        assert_eq!(all.hide(By::Module("someone.two"), "a")["hidden"], false);
        let seen = all.list().0["revision"].as_u64();
        let waiting = all.execute(By::Person, Action::List { after: seen });
        let (after, _) = tokio::join!(waiting, async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            drop(line);
        });
        assert_eq!(names(after.unwrap()), [r#"null "a""#]);
        all.show(one, item(json!({"text": "x"}))).unwrap();
        all.only(|module| module != "someone.one");
        assert_eq!(
            names(all.list().0),
            [r#"null "a""#],
            "its yes was taken back"
        );

        all.show(
            By::Person,
            item(json!({"name": "a", "text": "2", "seconds": 1})),
        )
        .unwrap();
        let seen = all.list().0["revision"].as_u64();
        let after = all.execute(By::Person, Action::List { after: seen }).await;
        assert!(names(after.unwrap()).is_empty(), "its time ended");
    }

    #[tokio::test]
    async fn hiding_everything_lasts_for_modules() {
        let all = Overlays::default();
        let one = By::Module("someone.one");
        let text = || item(json!({"text": "x"}));
        all.show(one, text()).unwrap();
        all.execute(By::Person, Action::HideAll {}).await.unwrap();
        assert_eq!(all.list().0["overlays"], json!([]));
        assert!(all.show(one, text()).is_err());
        all.show(By::Person, text()).unwrap();
        all.show(one, text())
            .expect("the person here wants to see things again");
    }
}
