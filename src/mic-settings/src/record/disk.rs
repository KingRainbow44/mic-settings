use std::collections::VecDeque;
use std::fs;
use std::io::ErrorKind;
use std::iter;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tracing::warn;

use crate::record::library::{Counts, count};
use crate::record::take::{SavedTake, Take};

#[derive(Debug)]
pub enum Order {
    StartTake(PathBuf),
    /// Goes to the running take and is flushed.
    Write(Vec<f32>),
    FinishTake,
    /// Ends the running take and deletes its file.
    DiscardTake,
    /// Saves a take that is already whole.
    Save {
        path: PathBuf,
        samples: Vec<f32>,
    },
    Delete(PathBuf),
    Count,
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    TakeRefused,
    /// The disk took no more, and this is what it has.
    TakeCutOff(Option<SavedTake>),
    TakeSaved(SavedTake),
    TakeDiscarded,
    Saved(SavedTake),
    SaveRefused,
    Deleted,
    WasGone,
    DeleteRefused,
    Counted(Counts),
}

/// Carries out orders one after the other, away from the thread of the window.
#[derive(Clone)]
pub struct Disk(Arc<Shared>);

struct Shared {
    orders: Mutex<VecDeque<Order>>,
    worker: Mutex<Worker>,
}

struct Worker {
    out: PathBuf,
    take: Option<Take>,
}

impl Disk {
    pub fn new(out: PathBuf) -> Self {
        Self(Arc::new(Shared {
            orders: Mutex::default(),
            worker: Mutex::new(Worker { out, take: None }),
        }))
    }

    pub fn order(&self, order: Order) {
        lock(&self.0.orders).push_back(order);
    }

    pub fn has_work(&self) -> bool {
        !lock(&self.0.orders).is_empty()
    }

    /// Works until nothing is left to do. A second caller waits, so the order always holds.
    pub fn work(&self) -> Vec<Answer> {
        let mut worker = lock(&self.0.worker);
        let mut answers = Vec::new();
        loop {
            // A guard in a `while let` would lock the window out for as long as we write.
            let next = lock(&self.0.orders).pop_front();
            let Some(order) = next else {
                return answers;
            };
            answers.extend(worker.carry_out(order));
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Adds a number when the name is taken, by a take of the terminal from the same second.
fn free_path(path: PathBuf) -> PathBuf {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let numbered = (2..).map(|number| path.with_file_name(format!("{name}_{number}.wav")));
    let mut paths = iter::once(path.clone()).chain(numbered);

    paths.find(|path| !path.exists()).unwrap_or(path)
}

impl Worker {
    fn carry_out(&mut self, order: Order) -> Option<Answer> {
        match order {
            Order::StartTake(path) => match Take::create(&free_path(path)) {
                Ok(take) => {
                    self.take = Some(take);
                    None
                }
                Err(error) => {
                    warn!("a take was not started: {error:#}");
                    Some(Answer::TakeRefused)
                }
            },
            Order::Write(samples) => {
                let mut take = self.take.take()?;
                match take.write(&samples).and_then(|()| take.flush()) {
                    Ok(()) => {
                        self.take = Some(take);
                        None
                    }
                    Err(error) => {
                        warn!("a take was cut off: {error}");
                        Some(Answer::TakeCutOff(take.close()))
                    }
                }
            }
            Order::FinishTake => {
                let mut take = self.take.take()?;
                let flushed = take.flush();
                Some(match (flushed, take.close()) {
                    (Ok(()), Some(saved)) => Answer::TakeSaved(saved),
                    (flushed, saved) => {
                        warn!("a take was cut off at its end: {flushed:?}");
                        Answer::TakeCutOff(saved)
                    }
                })
            }
            Order::DiscardTake => {
                if let Err(error) = self.take.take()?.discard() {
                    warn!("a take that is too short was not deleted: {error}");
                }
                Some(Answer::TakeDiscarded)
            }
            Order::Save { path, samples } => Some(match Take::save(&free_path(path), &samples) {
                Ok(saved) => Answer::Saved(saved),
                Err(error) => {
                    warn!("a take was not saved: {error:#}");
                    Answer::SaveRefused
                }
            }),
            Order::Delete(path) => Some(match fs::remove_file(&path) {
                Ok(()) => Answer::Deleted,
                Err(error) if error.kind() == ErrorKind::NotFound => Answer::WasGone,
                Err(error) => {
                    warn!("could not delete {}: {error}", path.display());
                    Answer::DeleteRefused
                }
            }),
            Order::Count => {
                let running = self.take.as_ref().map(Take::path);
                Some(Answer::Counted(count(&self.out, running)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::test_folder::{Folder, read_back};

    #[test]
    fn a_take_is_written_in_the_order_of_its_sound() {
        let folder = Folder::new("ordered");
        let path = folder.path().join("room").join("take.wav");
        let disk = Disk::new(folder.path().to_owned());
        disk.order(Order::StartTake(path.clone()));
        disk.order(Order::Write(vec![0.1; 3]));
        assert_eq!(disk.work(), []);
        assert_eq!(read_back(&path).1, [0.1; 3], "it was not flushed");

        disk.order(Order::Write(vec![0.2; 2]));
        disk.order(Order::FinishTake);
        let answers = disk.work();

        let [Answer::TakeSaved(saved)] = &answers[..] else {
            panic!("{answers:?}");
        };
        assert_eq!((&saved.path, saved.length_samples), (&path, 5));
        assert_eq!(read_back(&path).1, [0.1, 0.1, 0.1, 0.2, 0.2]);
        assert!(!disk.has_work());
    }

    #[test]
    fn what_belongs_to_a_refused_take_is_dropped() {
        let folder = Folder::new("refused");
        fs::write(folder.path(), b"a file where the folder should be").unwrap();
        let disk = Disk::new(folder.path().to_owned());
        disk.order(Order::StartTake(folder.path().join("room").join("1.wav")));
        disk.order(Order::Write(vec![0.1; 3]));
        disk.order(Order::FinishTake);
        disk.order(Order::DiscardTake);

        let answers = disk.work();
        fs::remove_file(folder.path()).unwrap();

        assert_eq!(answers, [Answer::TakeRefused]);
    }

    #[test]
    fn a_discarded_take_leaves_no_file() {
        let folder = Folder::new("discarded");
        let path = folder.path().join("take.wav");
        let disk = Disk::new(folder.path().to_owned());
        disk.order(Order::StartTake(path.clone()));
        disk.order(Order::Write(vec![0.1; 3]));
        disk.order(Order::DiscardTake);

        assert_eq!(disk.work(), [Answer::TakeDiscarded]);
        assert!(!path.exists());
    }

    #[test]
    fn a_file_is_deleted_once_and_missed_the_second_time() {
        let folder = Folder::new("deleted");
        let path = folder.path().join("take.wav");
        let disk = Disk::new(folder.path().to_owned());
        disk.order(Order::Save { path: path.clone(), samples: vec![0.1; 3] });
        disk.order(Order::Delete(path.clone()));
        disk.order(Order::Delete(path.clone()));

        let answers = disk.work();

        assert!(matches!(
            answers[..],
            [Answer::Saved(_), Answer::Deleted, Answer::WasGone]
        ));
        assert!(!path.exists());
    }
}
