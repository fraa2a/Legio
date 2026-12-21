/** @param {string} value */
export function foldSearchText(value) {
  return value.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase().trim();
}

/** @param {string} folded */
export function splitSearchWords(folded) {
  return folded.split(/[\s\-_:.]+/);
}

/**
 * Lower is better; null means the query does not match.
 * @param {string} foldedLabel
 * @param {readonly string[]} words
 * @param {string} foldedQuery
 * @param {string} [foldedKeywords]
 * @returns {0 | 1 | 2 | 3 | 4 | null}
 */
export function scoreSearchMatch(foldedLabel, words, foldedQuery, foldedKeywords) {
  if (foldedQuery === "") return 0;
  if (foldedLabel.startsWith(foldedQuery)) return 0;
  if (words.some((word) => word.startsWith(foldedQuery))) return 1;
  if (foldedLabel.includes(foldedQuery)) return 2;
  if (foldedKeywords?.includes(foldedQuery)) return 3;
  let position = 0;
  for (const character of foldedLabel) {
    if (character === foldedQuery[position]) {
      position += 1;
      if (position === foldedQuery.length) return 4;
    }
  }
  return null;
}

/**
 * @param {string} label
 * @param {string} query
 */
export function matchesSearchQuery(label, query) {
  const foldedQuery = foldSearchText(query);
  if (foldedQuery === "") return true;
  const foldedLabel = foldSearchText(label);
  return scoreSearchMatch(foldedLabel, splitSearchWords(foldedLabel), foldedQuery) !== null;
}
