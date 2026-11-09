import {readFileSync} from 'node:fs';
import {runInNewContext} from 'node:vm';

const web = new URL('../../crates/server/src/web/', import.meta.url);
const runtime = readFileSync(new URL('assets/fluent-runtime.min.js', web), 'utf8');
const messages = readFileSync(new URL('locales/en-US/browser.ftl', web), 'utf8');
export const browserWindow = {};
runInNewContext(runtime, {window: browserWindow});
browserWindow.installPlamenuMessages('en-US', messages);
