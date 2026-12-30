# Architecture in pictures

The same diagrams exist as an editable whiteboard, which the owner has. If they disagree, this file
wins. The reasons behind each choice are in [decisions.md](decisions.md).

## The parts

![How the parts of Podnest fit together](diagrams/1-the-parts.jpg)

Orange is the only part that controls Docker. Green keeps running when Podnest is stopped.

```mermaid
flowchart LR
    V[Visitors] -->|HTTPS| C
    U["You: dashboard, CLI, AI tools"] -->|HTTPS| C
    G["GitHub: reports each push"] -->|HTTPS| C

    subgraph S["Your server"]
        C["Caddy<br/>HTTPS and routing"]
        W["web<br/>dashboard, API, sign-in"]
        D[("Database<br/>also holds the job queue")]
        E["engine<br/>builds, runs, switches, repairs"]
        B["BuildKit<br/>only on while building"]
        A["Your apps and databases"]
    end

    C --> A
    C --> W
    W -->|saves jobs| D
    E -->|takes jobs| D
    E -->|live logs| W
    E -->|sets routes| C
    E -->|starts, checks, stops| A
    E --> B

    classDef power fill:#f6b26b,stroke:#7a4a10,color:#1a1a1a
    classDef yours fill:#b6d7a8,stroke:#38761d,color:#1a1a1a
    class E power
    class A yours
```

`web` and `engine` are one Rust program started in two modes. `web` faces the internet and never
gets Docker, so a break-in there does not hand over the server.

## A push goes live

![What happens when you push code](diagrams/2-a-deploy.jpg)

```mermaid
sequenceDiagram
    participant G as GitHub
    participant W as web
    participant D as Database
    participant E as engine
    participant C as Caddy
    G->>W: Push
    W->>W: Check the signature
    W->>D: Save the deploy and its job
    E->>D: Take the job
    E->>E: Build the image
    E->>E: Start it beside the old version
    E->>E: Check that it answers
    E->>D: This deploy is now live
    E->>C: Send visitors to the new version
    Note over E,C: The old version finishes its open requests for 30 seconds, then sleeps
    E->>G: Show the result on the commit
    E->>E: Watch real errors for 10 minutes
```

## The states of a deploy

```mermaid
stateDiagram-v2
    [*] --> queued
    queued --> building
    queued --> canceled: newer push or stopped
    building --> starting
    building --> queued: server restarted
    building --> canceled: stopped
    building --> failed
    starting --> checking
    starting --> failed
    checking --> ready
    checking --> failed
    ready --> [*]
```

"Live" is not a state. Each service points to one ready deploy, and visitors see that one. A deploy
that was interrupted twice becomes `failed` and says why.

## Rollback

![How rollback works](diagrams/3-rollback.jpg)

```mermaid
flowchart TD
    R["You press Roll back"] --> Q{"Did the database<br/>change since then?"}
    Q -->|no| O["Old version wakes up<br/>and is checked"]
    Q -->|yes| P["You choose"]
    P --> K["Code only<br/>(the default)"]
    P --> M["Code and database<br/>shows what newer data you lose,<br/>saves today's copy first"]
    K --> O
    M --> O
    O --> L["Old version is live"]
    L --> N["New pushes build but wait<br/>until you press Resume"]
```

## Every change takes the same path

```mermaid
flowchart LR
    X["Dashboard, CLI,<br/>MCP or script"] --> P{"Allowed?"}
    P -->|no| F["Refused, and recorded"]
    P -->|yes| Q{"Needs approval?"}
    Q -->|yes| H["Saved as a plan<br/>until a person approves"]
    Q -->|no| T
    H -->|approved| T["One transaction:<br/>make the change,<br/>write the audit record,<br/>save how to undo it"]
    T --> Z["Done, can be undone"]
```

## How work is organised

![Teams, projects and environments](diagrams/5-how-work-is-organised.jpg)

```mermaid
flowchart TD
    T["Team<br/>people, roles, audit log"] --> P["Project"]
    P --> E1["Production"]
    P --> E2["Staging"]
    P --> E3["Preview of a pull request"]
    E1 --> A1["App"]
    E1 --> A2[("Database")]
    E1 --> A3["One-click service"]
    A1 --> D1["Live deploy"]
    A1 --> D2["Sleeping deploys, kept for rollback"]
    E3 --> B2[("Masked copy of the database")]
```

Each environment has its own network, so environments and projects cannot reach each other.

## Build schedule

![Six days to the public beta](diagrams/4-build-schedule.png)

```mermaid
gantt
    dateFormat YYYY-MM-DD HH:mm
    axisFormat %a %d %b
    section Base
    Foundation, 1 thread then 5     :crit, 2026-12-31 00:00, 24h
    6 side jobs, no shared code     :2026-12-31 00:00, 24h
    section Features
    14 areas, about 45 threads      :2026-12-31 12:00, 80h
    Small jobs, about 50 threads    :2026-12-31 12:00, 80h
    Feature stop                    :milestone, 2027-01-03 20:00, 0h
    section Launch
    Test on the server, fix, launch :crit, 2027-01-04 00:00, 24h
    Spare time                      :2027-01-05 00:00, 24h
```

There is no limit on threads. The two feature bars have no fixed start: each thread begins when the
part it needs is merged. The list is in [areas.md](areas.md).
