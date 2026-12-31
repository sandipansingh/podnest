import { readFileSync, readdirSync } from 'node:fs';

/** Switch this on when the first release is out. The pages then show the install command. */
export const RELEASED = false;
export const BETA = '4 January 2027';
export const REPO = 'https://github.com/sandipansingh/podnest';

/** How many one-click services started in a real test. Only those may be offered. */
const checks = new URL('../templates/checks/', `file://${process.cwd()}/`);
export const SERVICES = readdirSync(checks).filter(
  (file) => file.endsWith('.json') && JSON.parse(readFileSync(new URL(file, checks), 'utf8')).ok === true,
).length;
