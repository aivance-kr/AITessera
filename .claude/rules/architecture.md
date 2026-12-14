---
paths:
  - "app/**/*.php"
  - "tests/**/*.php"
---

## Core Architecture Patterns

### Request handling flow

```
public/index.php
  → load .env → build DI container
  → PSR-15 middleware pipeline (Relay)
      [ErrorHandler → TrailingSlash → Cors → RateLimit → JwtAuth → RouteDispatch]
  → Controller → Service → Repository (PDO)
  → return PSR-7 Response
```

> `TrailingSlashMiddleware` normalizes trailing slashes (`/api/docs/` → `/api/docs`). Since public
> paths and routing use exact matching, omitting this normalization causes 401/404 on a trailing slash.

### JWT authentication flow

`JwtAuthMiddleware` (PSR-15) validates the `Authorization: Bearer` token via `lcobucci/jwt`, then
carries the user ID in the request context to the next middleware. Controllers pull it out of a
request attribute. It is valid **only within the request scope**, with no separate global state.

```php
// JwtAuthMiddleware → inject into a request attribute after validation
$request = $request->withAttribute('userId', (int) $claims->get('sub'));
return $handler->handle($request);

// used in a Controller
$userId = (int) $request->getAttribute('userId');
```

> JWT validation constraints (`SignedWith`, `StrictValidAt`, fixed algorithm) are key to preventing
> auth bypass — see the global [`~/.claude/php-rules/security.md`](~/.claude/php-rules/security.md).

### Absolute prohibitions for a framework-less architecture

In addition to the layer responsibilities in the global [`~/.claude/php-rules/code-style.md`](~/.claude/php-rules/code-style.md), the following are especially enforced since there is no framework.

| Prohibited | Reason |
|------|------|
| Running SQL directly in a Controller or Service | data access must be isolated in the Repository |
| Referencing `PDO`/`Redis` directly as a global/singleton | must go through the DI container (constructor injection) |
| Instantiating `new Service()` directly | the container injects it — manual `new` is prohibited |
| Manipulating auth state outside middleware | auth is handled in one place only: `JwtAuthMiddleware` |
| Exposing files outside `public/` to the web | the only entry point is `public/index.php` |

### OpenAPI docs (where they're organized)

Follow the OpenAPI rules in the global [`~/.claude/php-rules/api-design.md`](~/.claude/php-rules/api-design.md); AITessera specifics:
- Define **request/response schemas** as `#[OA\Schema]` components under `src/OpenApi/Schema/` and reference them with `$ref` (no inline duplication).
- Every 4xx/5xx response references the shared `ErrorResponse` component.
- Global definitions (Info, Server, the `bearerAuth` security scheme) live in `src/OpenApiSpec.php`.
- Spec path: `/api/v1/openapi.json` (swagger-php v5 scans `src/` → JSON; cached in production).
