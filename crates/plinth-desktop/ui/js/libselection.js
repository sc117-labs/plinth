// The library row a selection names — one pure predicate shared by the store's `librarySelection` and the
// workbench's four-step strip (issue #770), so the strip and the launch panel never disagree about whether
// the chosen model's files are on this PC. Kept free of imports so pure modules and node tests can use it.

/** The library row a selection names: only the row that holds the selection's own file id when the selection carries one
 *  (a file id names the folder too), otherwise the old repo/file/revision identity. A row that has gone since the
 *  selection was saved is not a row: no other folder of the repository, and never `main`, stands in for it. */
export function selectionRow(S, cur) {
  if (!cur) return null;
  const library = S?.library || [];
  if (cur.library_id) {
    return library.find((l) => l.repo === cur.repo && (l.files || []).some((f) => f.id === cur.library_id && (f.name === cur.file
      // A selection saved for a native pack's companion (`MTP/…strata`, `Vision.strata`) still belongs to that model.
      || (/\.strata$/i.test(cur.file || '') && /\.strata$/i.test(f.name)))));
  }
  return library.find((l) => l.repo === cur.repo
    && (cur.revision ? l.revision === cur.revision : !l.revision || l.engine)
    && ((l.files || []).some((f) => f.name === cur.file)
      // A selection saved for a native pack's companion (`MTP/…strata`, `Vision.strata`) still belongs to that model: the
      // library row lists the pack, and the backend prepares the main pack beside it (issues #75 and #94).
      || (/\.strata$/i.test(cur.file || '') && (l.files || []).some((f) => /\.strata$/i.test(f.name)))));
}