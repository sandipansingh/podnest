---
title: Log targets
description: Copy the log of an app to a log service.
---

:::caution
**Experimental:** none of these was tried with a real account yet.
:::

Podnest can copy what an app writes to a log service. The log also stays on your server.

Supported services: Grafana Loki, Axiom, New Relic, AWS CloudWatch, OpenTelemetry (OTLP over HTTP)
and Fluent Bit.

1. Open **Connections**, choose **New connection**, and pick a log service. Fill in its fields. Only
   an Owner of the team can add a connection.
2. Open the app's **Logs** and choose log services.

An app can copy to at most 5 places.
