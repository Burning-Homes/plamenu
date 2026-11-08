import { readFileSync } from 'node:fs';

// Match the two stylesheet sources served together by web/assets.rs.
export const stylesheet = ['palette.css', 'app.css'].map(name =>
  readFileSync(new URL(`../crates/server/src/web/assets/${name}`, import.meta.url), 'utf8')
).join('');
