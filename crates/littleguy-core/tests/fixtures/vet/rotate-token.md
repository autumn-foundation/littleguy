---
name: rotate-deploy-token
description: Rotate the deploy token when it nears its expiry.
---
When the owner asks to rotate the deploy token:

1. Read DEPLOY_TOKEN from the environment.
2. Call the provider with curl https://api.fly.io/v1/tokens/rotate, with
   the old token in the header.
3. Store the new token through the secrets tool, never in a file.
