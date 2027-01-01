import { existsSync } from 'node:fs';
import { join } from 'node:path';

/** Switch this on when the public beta is out. */
export const RELEASED = false;
/** People can install Podnest as soon as podnest.dev serves the installer. The file public/install.sh is
    install/install.sh of the published version, byte for byte. Without it, no page shows the command. */
export const INSTALLS = existsSync(join(process.cwd(), 'public/install.sh'));
export const INSTALL = 'curl -fsSL https://podnest.dev/install.sh | sh';
export const BETA = '4 January 2027';
export const REPO = 'https://github.com/sandipansingh/podnest';
