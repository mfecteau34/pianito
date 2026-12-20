//! Tuning logic, temperament calculations, and session management.

pub mod chord;
pub mod chord_advice;
pub mod chord_analysis;
pub mod chord_session;
pub mod entropy;
pub mod listen;
pub mod flow;
pub mod history;
pub mod inharmonicity;
pub mod notes;
pub mod order;
pub mod pitch_advice;
pub mod profile;
pub mod session;
pub mod stretch;
pub mod temperament;
pub mod tour;
pub mod tuning_file;
pub mod verification;

pub use flow::{CurrentNote, TuningFlow};
pub use notes::{Note, Stringing, NOTES, NOTE_COUNT};
pub use order::TuningOrder;
pub use profile::{PianoProfile, ProfiledNote};
pub use session::{CompletedNote, Session, TuningMode};
pub use stretch::StretchCurve;
pub use temperament::Temperament;
