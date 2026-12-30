use std::collections::VecDeque;
use std::sync::Condvar;

use super::*;
use crate::maker::{Hooks, Made, Readability};
use crate::names::LayerName;
use crate::state::{Architecture, Credentials, Placed, Source};

const FIRST: Duration = Duration::from_millis(50);
const LONGEST: Duration = Duration::from_secs(60);

/// What the stand-in registry answers to one ask.
enum Answer {
    Busy(Option<Duration>),
    Stands(&'static str, &'static str),
    Lacks,
}

/// A registry that answers each GET in turn from `answers` (the last one
/// again once they run out), and answers a HEAD itself when the name still
/// stands for what the asker knows. Asks wait while `shut`.
#[derive(Default)]
struct Registry {
    answers: Mutex<VecDeque<Answer>>,
    gets: AtomicUsize,
    heads: AtomicUsize,
    /// The names asked, in order.
    asked: Mutex<Vec<String>>,
    shut: Mutex<bool>,
    opened: Condvar,
}

impl Registry {
    fn answering(answers: impl IntoIterator<Item = Answer>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into_iter().collect()),
            ..Self::default()
        })
    }

    fn shut(self: Arc<Self>) -> Arc<Self> {
        *super::super::lock(&self.shut) = true;
        self
    }

    fn open(&self) {
        *super::super::lock(&self.shut) = false;
        self.opened.notify_all();
    }

    fn gets(&self) -> usize {
        self.gets.load(Ordering::SeqCst)
    }

    fn heads(&self) -> usize {
        self.heads.load(Ordering::SeqCst)
    }

    fn next(&self) -> Answer {
        let mut answers = super::super::lock(&self.answers);
        match answers.len() {
            0 => Answer::Lacks,
            1 => match &answers[0] {
                Answer::Busy(after) => Answer::Busy(*after),
                Answer::Stands(named, digest) => Answer::Stands(named, digest),
                Answer::Lacks => Answer::Lacks,
            },
            _ => answers.pop_front().expect("an answer"),
        }
    }
}

impl Maker for Registry {
    fn resolve(&self, image: &Image) -> anyhow::Result<ImageDigest> {
        Ok(self.resolve_knowing(image, None)?.digest)
    }

    fn resolve_knowing(
        &self,
        image: &Image,
        known: Option<&Resolution>,
    ) -> anyhow::Result<Resolution> {
        let mut shut = super::super::lock(&self.shut);
        while *shut {
            shut = self.opened.wait(shut).unwrap_or_else(|e| e.into_inner());
        }
        drop(shut);
        super::super::lock(&self.asked).push(image.image.clone());
        let name = virtax_images::ImageName::new(image.image.clone());
        let answer = self.next();
        if let Some(known) = known {
            self.heads.fetch_add(1, Ordering::SeqCst);
            match &answer {
                Answer::Stands(named, _) if known.named.0 == *named => return Ok(known.clone()),
                Answer::Busy(_) => {}
                _ => {
                    self.gets.fetch_add(1, Ordering::SeqCst);
                }
            }
        } else {
            self.gets.fetch_add(1, Ordering::SeqCst);
        }
        match answer {
            Answer::Busy(retry_after) => Err(virtax_images::ImageError::Busy {
                image: name,
                reason: "the server answered 429 Too Many Requests".to_owned(),
                retry_after,
            }
            .into()),
            Answer::Stands(named, digest) => Ok(Resolution {
                digest: digest.into(),
                named: named.into(),
            }),
            Answer::Lacks => Err(virtax_images::ImageError::NoSuchImage {
                image: name,
                reason: "MANIFEST_UNKNOWN: manifest unknown".to_owned(),
            }
            .into()),
        }
    }

    fn make(&self, _: &Source, _: &LayerName, _: Arc<dyn Hooks>) -> anyhow::Result<Made> {
        anyhow::bail!("not made in these tests")
    }

    fn readability(&self, _: &LayerName, _: &[Placed]) -> anyhow::Result<Readability> {
        Ok(Readability::Readable)
    }
}

fn image(name: &str) -> Image {
    Image {
        image: name.into(),
        size: 0,
        credentials: None,
        architecture: None,
    }
}

const ALPINE: &str = "registry.test/alpine:3";
const INDEX: &str = "sha256:1111";
const DIGEST: &str = "sha256:2222";

fn maker(registry: &Arc<Registry>) -> Arc<dyn Maker> {
    Arc::clone(registry) as Arc<dyn Maker>
}

/// A disk's ask: joined now, its answer awaited.
struct Disk {
    said: watch::Receiver<Asked>,
    /// Held for its drop: the disk waits while it is.
    _waiting: Waiting,
}

fn disk(asks: &Arc<Asks>, image: &Image, registry: &Arc<Registry>) -> Disk {
    let (question, waiting) = asks.join(image, &maker(registry), FIRST, LONGEST);
    Disk {
        said: question.subscribe(),
        _waiting: waiting,
    }
}

impl Disk {
    async fn answer(&mut self) -> Result<ImageDigest, String> {
        let said = self
            .said
            .wait_for(|said| matches!(said, Asked::Answered(_)))
            .await
            .expect("the question is answered");
        match &*said {
            Asked::Answered(answer) => answer.clone(),
            _ => unreachable!(),
        }
    }

    async fn busy(&mut self) -> String {
        let said = self
            .said
            .wait_for(|said| matches!(said, Asked::Busy(_)))
            .await
            .expect("the registry answers busy");
        match &*said {
            Asked::Busy(why) => why.clone(),
            _ => unreachable!(),
        }
    }
}

async fn answer(
    asks: &Arc<Asks>,
    image: &Image,
    registry: &Arc<Registry>,
) -> Result<ImageDigest, String> {
    disk(asks, image, registry).answer().await
}

/// Lets every task the clock has woken run, without moving it.
async fn settled() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn disks_of_one_name_asked_together_make_one_ask() {
    let registry = Registry::answering([Answer::Stands(INDEX, DIGEST)]).shut();
    let asks = Arc::new(Asks::default());
    let mut disks: Vec<Disk> = (0..5)
        .map(|_| disk(&asks, &image(ALPINE), &registry))
        .collect();
    registry.open();
    for disk in &mut disks {
        assert_eq!(disk.answer().await, Ok(DIGEST.into()));
    }
    assert_eq!(registry.gets(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_registry_that_says_when_is_asked_again_once_for_all_and_no_sooner() {
    let registry = Registry::answering([
        Answer::Busy(Some(Duration::from_secs(30))),
        Answer::Stands(INDEX, DIGEST),
    ])
    .shut();
    let asks = Arc::new(Asks::default());
    let mut disks: Vec<Disk> = (0..4)
        .map(|_| disk(&asks, &image(ALPINE), &registry))
        .collect();
    registry.open();
    for disk in &mut disks {
        let why = disk.busy().await;
        assert!(
            why.contains("429 Too Many Requests") && why.ends_with("again in 30s"),
            "{why}"
        );
    }
    tokio::time::sleep(Duration::from_secs(29)).await;
    settled().await;
    assert_eq!(registry.gets(), 1, "not asked again before its Retry-After");
    for disk in &mut disks {
        assert_eq!(disk.answer().await, Ok(DIGEST.into()));
    }
    assert_eq!(registry.gets(), 2, "asked again once for all the disks");
}

#[tokio::test(start_paused = true)]
async fn a_busy_registry_holds_the_asks_of_its_other_names() {
    let registry = Registry::answering([
        Answer::Busy(Some(Duration::from_secs(20))),
        Answer::Stands(INDEX, DIGEST),
    ]);
    let asks = Arc::new(Asks::default());
    let mut first = disk(&asks, &image(ALPINE), &registry);
    first.busy().await;
    let mut other = disk(&asks, &image("registry.test/debian:12"), &registry);
    tokio::time::sleep(Duration::from_secs(19)).await;
    settled().await;
    assert_eq!(
        registry.gets(),
        1,
        "the other name waits for the registry too"
    );
    assert_eq!(other.answer().await, Ok(DIGEST.into()));
    assert_eq!(first.answer().await, Ok(DIGEST.into()));
}

#[tokio::test(start_paused = true)]
async fn a_name_stands_five_minutes_and_is_then_asked_with_a_head() {
    let registry = Registry::answering([Answer::Stands(INDEX, DIGEST)]);
    let asks = Arc::new(Asks::default());
    assert_eq!(
        answer(&asks, &image(ALPINE), &registry).await,
        Ok(DIGEST.into())
    );
    tokio::time::advance(Duration::from_secs(5 * 60 - 1)).await;
    assert_eq!(
        answer(&asks, &image(ALPINE), &registry).await,
        Ok(DIGEST.into())
    );
    assert_eq!(
        (registry.gets(), registry.heads()),
        (1, 0),
        "within five minutes nothing is asked"
    );
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(
        answer(&asks, &image(ALPINE), &registry).await,
        Ok(DIGEST.into())
    );
    assert_eq!(
        (registry.gets(), registry.heads()),
        (1, 1),
        "after them, a HEAD alone"
    );
}

#[tokio::test(start_paused = true)]
async fn a_name_that_stands_for_another_index_is_fetched_again() {
    let registry = Registry::answering([
        Answer::Stands(INDEX, DIGEST),
        Answer::Stands("sha256:3333", "sha256:4444"),
    ]);
    let asks = Arc::new(Asks::default());
    assert_eq!(
        answer(&asks, &image(ALPINE), &registry).await,
        Ok(DIGEST.into())
    );
    tokio::time::advance(how_long_a_name_stands()).await;
    assert_eq!(
        answer(&asks, &image(ALPINE), &registry).await,
        Ok("sha256:4444".into())
    );
    assert_eq!((registry.gets(), registry.heads()), (2, 1));
}

#[tokio::test(start_paused = true)]
async fn a_failure_is_not_kept() {
    let registry = Registry::answering([Answer::Lacks, Answer::Stands(INDEX, DIGEST)]);
    let asks = Arc::new(Asks::default());
    let failed = answer(&asks, &image(ALPINE), &registry).await;
    assert!(failed.is_err_and(|why| why.contains("MANIFEST_UNKNOWN")));
    assert_eq!(
        answer(&asks, &image(ALPINE), &registry).await,
        Ok(DIGEST.into())
    );
    assert_eq!(registry.gets(), 2);
}

#[tokio::test(start_paused = true)]
async fn another_credential_or_architecture_asks_for_itself() {
    let registry = Registry::answering([Answer::Stands(INDEX, DIGEST)]);
    let asks = Arc::new(Asks::default());
    let with = |username: &str, password: &str| Image {
        credentials: Some(Credentials {
            username: username.into(),
            password: password.into(),
        }),
        ..image(ALPINE)
    };
    let arm = Image {
        architecture: Some(Architecture::Arm64),
        ..image(ALPINE)
    };
    for asked in [
        image(ALPINE),
        with("a", "b"),
        with("a", "c"),
        with("ab", ""),
        arm,
    ] {
        assert_eq!(answer(&asks, &asked, &registry).await, Ok(DIGEST.into()));
        assert_eq!(answer(&asks, &asked, &registry).await, Ok(DIGEST.into()));
    }
    assert_eq!(registry.gets(), 5);
}

#[tokio::test(start_paused = true)]
async fn a_name_written_with_its_digest_is_asked_once() {
    let registry = Registry::answering([Answer::Stands(DIGEST, DIGEST)]);
    let asks = Arc::new(Asks::default());
    let pinned = image(&format!("registry.test/alpine@{DIGEST}"));
    assert_eq!(answer(&asks, &pinned, &registry).await, Ok(DIGEST.into()));
    tokio::time::advance(Duration::from_secs(24 * 3600)).await;
    assert_eq!(answer(&asks, &pinned, &registry).await, Ok(DIGEST.into()));
    assert_eq!((registry.gets(), registry.heads()), (1, 0));
}

#[tokio::test(start_paused = true)]
async fn a_disk_gone_while_it_waits_leaves_the_others_waiting() {
    let registry = Registry::answering([
        Answer::Busy(Some(Duration::from_secs(30))),
        Answer::Stands(INDEX, DIGEST),
    ]);
    let asks = Arc::new(Asks::default());
    let mut gone = disk(&asks, &image(ALPINE), &registry);
    let mut stays = disk(&asks, &image(ALPINE), &registry);
    gone.busy().await;
    stays.busy().await;
    drop(gone);
    let answered = tokio::time::timeout(Duration::from_secs(60), stays.answer()).await;
    assert_eq!(
        answered,
        Ok(Ok(DIGEST.into())),
        "the disk that stays is answered"
    );
    assert_eq!(registry.gets(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_held_question_no_one_waits_on_is_let_go() {
    let registry = Registry::answering([
        Answer::Busy(Some(Duration::from_secs(30))),
        Answer::Stands(INDEX, DIGEST),
    ]);
    let asks = Arc::new(Asks::default());
    let mut gone = disk(&asks, &image(ALPINE), &registry);
    gone.busy().await;
    drop(gone);
    tokio::time::sleep(Duration::from_secs(31)).await;
    settled().await;
    assert_eq!(registry.gets(), 1, "no one waits: not asked again");
    assert!(super::super::lock(&asks.under_way).is_empty());
}
