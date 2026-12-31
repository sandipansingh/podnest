---
title: Prometheus metrics
description: Read usage numbers of apps and servers with Prometheus.
---

Podnest can show the newest usage numbers as text that Prometheus reads. It is off until you turn it
on, and it needs monitoring on, which saves the numbers once a minute.

1. Turn on metrics in **Settings**.
2. Make an [API key](/docs/teams/api-keys/) with the permission `usage.read`.
3. Point Prometheus at `https://<your dashboard>/api/v1/metrics` with that key as the bearer token.

```yaml
scrape_configs:
  - job_name: podnest
    scheme: https
    metrics_path: /api/v1/metrics
    authorization:
      credentials: YOUR_KEY
    static_configs:
      - targets: [deploy.example.com]
```
