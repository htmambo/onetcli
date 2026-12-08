#[derive(Clone, Default)]
pub(crate) struct PageLoad {
    generation: u64,
    metadata_ready: bool,
}

impl PageLoad {
    pub(crate) fn begin(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.metadata_ready = false;
        self.generation
    }

    pub(crate) fn accepts(&self, generation: u64) -> bool {
        generation == self.generation
    }

    pub(crate) fn apply_metadata(&mut self, generation: u64, success: bool) -> bool {
        if !self.accepts(generation) {
            return false;
        }
        self.metadata_ready = success;
        true
    }

    pub(crate) fn metadata_ready(&self) -> bool {
        self.metadata_ready
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_page_rejects_an_older_metadata_response() {
        let mut load = PageLoad::default();
        let first = load.begin();
        let second = load.begin();
        assert!(!load.accepts(first));
        assert!(load.accepts(second));
        assert!(!load.apply_metadata(first, true));
        assert!(!load.metadata_ready());
    }

    #[test]
    fn edits_wait_for_successful_metadata_and_stop_on_reload() {
        let mut load = PageLoad::default();
        let first = load.begin();
        assert!(!load.metadata_ready());
        assert!(load.apply_metadata(first, false));
        assert!(!load.metadata_ready());
        assert!(load.apply_metadata(first, true));
        assert!(load.metadata_ready());
        load.begin();
        assert!(!load.metadata_ready());
    }
}
