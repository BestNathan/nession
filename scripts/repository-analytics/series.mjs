// Versioned series identifiers. A semantic-rule change moves the semantic
// series; the inventory series is physical-only and has no semantic payload.
export const INVENTORY_SERIES = 'inventory-history-preview-v1';
export const SEMANTIC_SERIES = 'semantic-history-preview-v2';
export const SERIES = Object.freeze([SEMANTIC_SERIES, INVENTORY_SERIES]);
export const isSemanticSeries = series => series === SEMANTIC_SERIES;
export const DAILY_PATH = /^repository\/daily\/(\d{4})\/(\d{2})\/(\d{2})\/(semantic-history-preview-v2|inventory-history-preview-v1)\.json$/;
