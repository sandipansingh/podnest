import { chmodSync, lstatSync, unlinkSync } from "node:fs";
import { createHelper } from "./server.ts";

const socketPath = process.env.PODNEST_SAML_SOCKET ?? "/run/podnest/saml.sock";

// A hard stop leaves the old socket behind.
const old = lstatSync(socketPath, { throwIfNoEntry: false });
if (old && !old.isSocket()) {
  console.error(`${socketPath} exists and is not a socket.`);
  process.exit(1);
}
if (old) unlinkSync(socketPath);

const server = createHelper();
process.umask(0o117); // The socket is never open to everyone, not even for a moment.
server.listen(socketPath, () => {
  chmodSync(socketPath, 0o660);
  console.log(`podnest-saml is ready on ${socketPath}`);
});

for (const signal of ["SIGTERM", "SIGINT"] as const) {
  process.once(signal, () => {
    server.close(() => process.exit(0));
    server.closeIdleConnections();
  });
}
