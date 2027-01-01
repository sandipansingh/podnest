# Docker Swarm

A Compose project can run on all servers of a Docker Swarm. When a server is lost, its copies start on
the others. **It is written, but switched off** (`READY` in `crates/actions/src/areas/swarm/mod.rs`)
until it has worked on real servers.

## What you need

- A Docker Swarm that you made yourself with `docker swarm init` and `docker swarm join`. Podnest never
  makes or changes one.
- Every server of it that shall run the project must be in Podnest, with the same team. Others get
  nothing from Podnest.
- Between the servers: ports 2377 (TCP), 7946 (TCP and UDP) and 4789 (UDP), and the protocol ESP
  (number 50).
  Podnest's own server firewall lets them in by itself, from the servers of the Swarm only. It learns
  their addresses with a deploy. So make the Swarm and deploy first, then switch the firewall on. Before
  another server joins, open port 2377 (TCP) there, and close it again a minute after. A server that
  left stays on the list until you run `docker node rm`. A server
  that you take out of Podnest keeps its rules. Encrypted networks only: a stack of your
  own with a plain overlay network does not work through this firewall.
- A server behind an address that is not its own needs the right `--advertise-addr`.
- **Three managers.** With one or two, a lost manager stops every change. What runs keeps running.
- **Servers that you trust equally.** Whoever controls one manager controls every server of the Swarm,
  also the one Podnest runs on if it is in it, and can read the env vars of all projects there.
- Docker's own runtime. A server whose `default-runtime` is NVIDIA's gets no containers.

Only the owner of the install switches it on. The next deploy then does it, and the project is away
for a moment.

## What it does

- `deploy.replicas` in the Compose file says how many copies run. All count for the team's limits.
- Podnest builds and downloads every image itself and sends it to each server. The Swarm never
  downloads one.
- Each project has a private, encrypted network. Two projects cannot reach each other.
- Nothing opens a port. Visitors come through the Caddy of any server of the Swarm, with the same
  login gate and site rules.
- An update starts new copies before it stops the old ones.
- Status and logs show all copies together.

- When only Podnest loses a server for a moment, what runs there goes on. A server without Podnest's
  firewall loses its containers.
- Going back to a version from the time on the Swarm works only while Swarm is switched on.

## What it does not do

- **Cleaning a full disk leaves these projects out**, by itself and with "Make room now", because other
  servers run their versions too. Only the number of versions to keep counts for them.
- Switch it off and deploy **before** you take the Swarm itself apart. The project's own server must
  answer then, so that two containers never use the same data.
- It cannot move to another server of Podnest while it is on a Swarm.
- **Data does not move.** A service with a volume runs once, on the project's own server. When that
  server is lost, it is away until the server is back. Put data that must always be there in a
  database outside.
- Podnest itself runs on one server. When it is lost, the project goes on, but nobody can change it.
- DNS must name the servers that take visitors. Podnest does not change it when a server is lost. When
  a name points to several servers, the check for a certificate can reach another one than the one
  that asked. Use a DNS provider for certificates then.
- No ports, no folders of the server, no graphics cards.
- The project cannot reach other apps and databases of its environment by their names, and they
  cannot reach it.
- Podnest's firewall covers every stack on the Swarm, also those that it did not make. They keep the
  internet, but lose the private network and the servers' own ports.
- The terminal, the file browser and scheduled jobs reach only copies on the project's own server.
- When the number of copies changes, the log can miss or repeat a line.

## What was tried

`crates/engine/tests/swarm.rs`, with three Docker hosts on one computer. It needs containers with full
rights, so `make check` does not run it. Run it only on a computer that you can throw away:
`scripts/test.sh -p podnest-engine --test swarm -- --ignored`

- Deploy, update under traffic, going back, stop, start and leaving the Swarm.
- What apps cannot reach: another project, the other servers, the server itself. The firewall itself has more tests in
  `install/tests/firewall.sh`.
- A server that vanishes, one that crashes and comes back, and a Swarm without enough managers.

The encrypted network was tried by hand in a virtual machine with Ubuntu 24.04: Podnest deployed a
project on three Docker hosts there, Caddy reached every copy, and nothing readable was on the wire.
The two tests above run without encryption, because cloud machines often cannot do it.

Podnest's server firewall was tried there too: the encrypted network works through its rules.

Not tried: real servers in different places, and a real certificate for a name on several servers.
