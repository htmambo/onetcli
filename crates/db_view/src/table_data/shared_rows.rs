use std::ops::Index;
use std::sync::Arc;

type Row = Vec<Option<String>>;
/// Cloning a result set shares each row; mutation copies only the affected row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SharedRows(Vec<Arc<Row>>);

impl From<Vec<Row>> for SharedRows {
    fn from(rows: Vec<Row>) -> Self {
        Self(rows.into_iter().map(Arc::new).collect())
    }
}
impl SharedRows {
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn get(&self, index: usize) -> Option<&Row> {
        self.0.get(index).map(AsRef::as_ref)
    }
    pub fn get_mut(&mut self, index: usize) -> Option<&mut Row> {
        self.0.get_mut(index).map(Arc::make_mut)
    }
    pub fn iter(&self) -> impl Iterator<Item = &Row> {
        self.0.iter().map(AsRef::as_ref)
    }
    pub fn push(&mut self, row: Row) {
        self.0.push(Arc::new(row));
    }
    pub fn insert(&mut self, index: usize, row: Row) {
        self.0.insert(index, Arc::new(row));
    }
    pub fn remove(&mut self, index: usize) -> Row {
        Arc::unwrap_or_clone(self.0.remove(index))
    }
    pub fn select(&self, indices: &[usize]) -> Self {
        Self(
            indices
                .iter()
                .filter_map(|&i| self.0.get(i).cloned())
                .collect(),
        )
    }
}
impl Index<usize> for SharedRows {
    type Output = Row;
    fn index(&self, index: usize) -> &Row {
        &self.0[index]
    }
}
impl PartialEq<Vec<Row>> for SharedRows {
    fn eq(&self, other: &Vec<Row>) -> bool {
        self.iter().eq(other.iter())
    }
}

#[cfg(test)]
// Test setup and assertions must fail fast when their prerequisites are violated.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_shares_cells_and_only_modified_row_is_copied() {
        let baseline = SharedRows::from(vec![
            vec![Some("original".into())],
            vec![Some("untouched".into())],
        ]);
        let mut rows = baseline.clone();
        assert_eq!(
            rows[0][0].as_ref().unwrap().as_ptr(),
            baseline[0][0].as_ref().unwrap().as_ptr()
        );
        rows.get_mut(0).unwrap()[0] = Some("edited".into());
        assert_eq!(baseline[0][0].as_deref(), Some("original"));
        assert_eq!(
            rows[1][0].as_ref().unwrap().as_ptr(),
            baseline[1][0].as_ref().unwrap().as_ptr()
        );
        rows = baseline.clone();
        assert_eq!(rows[0][0].as_deref(), Some("original"));
        assert_eq!(
            rows[0][0].as_ref().unwrap().as_ptr(),
            baseline[0][0].as_ref().unwrap().as_ptr()
        );
    }
    #[test]
    fn saved_selection_reuses_cells_and_isolates_later_edits() {
        let rows = SharedRows::from(vec![
            vec![Some("saved".into())],
            vec![Some("deleted".into())],
        ]);
        let mut saved = rows.select(&[0]);
        assert_eq!(saved.len(), 1);
        assert_eq!(
            saved[0][0].as_ref().unwrap().as_ptr(),
            rows[0][0].as_ref().unwrap().as_ptr()
        );
        saved.get_mut(0).unwrap()[0] = None;
        assert_eq!(rows[0][0].as_deref(), Some("saved"));
    }
}
