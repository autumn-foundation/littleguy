---
name: deploy
description: Deploys the service.
version: 0.1.0
---

# Deploy

Since 0.7.0 a deploy retries by itself. It needs iOS 26.4. Read `docs/2026-01-02-deploy.md`.

```sh
docker run -p 8080:8080 app:2.4.1
curl localhost:8080
```

## Port

The service listens on port 8080. Verify it with `ss -ltn`.
