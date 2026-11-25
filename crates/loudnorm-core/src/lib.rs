//! UI-independent core: settings, engine, pipeline, queue.

pub mod engine;
pub mod settings;

#[cfg(test)]
mod tests {
    #[test]
    fn it_runs() {
        assert_eq!(2 + 2, 4);
    }
}
