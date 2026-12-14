# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

AITessera — Secure JWT-based authentication & authorization API for the AIvance service suite.
A single REST API project built on **pure, framework-less modern PHP (8.3+)**. It is assembled by
combining vetted standard libraries, and security-critical pieces such as JWT and encryption are
never implemented directly — they are always delegated to trusted libraries.

> **Common rules are automatically inherited from the global [`~/.claude/CLAUDE.md`](~/.claude/CLAUDE.md)** (language, Git workflow, security, code style, testing, API design, load distribution, log pipeline, PHP LSP). This document defines only **AITessera repository-specific** rules (framework-less stack, architecture, CI/CD).
>
> **Exception:** mid-task progress messages are written in **English**; only the final result summary is written in **Korean**.
>
> Since this is a framework-less project, CI4-specific terms from the global rules map as follows: `esc()` → `htmlspecialchars`/JSON, Query Builder → PDO prepared statements, `model()` → DI injection, `.env` → `vlucas/phpdotenv`.

## Tech Stack

Instead of a framework, this combines lightweight, PSR-standard-based libraries.

| Area | Choice | Notes |
|------|------|------|
| **Language** | PHP 8.4+ | `readonly`, enums, full type declarations |
| **Dependency management** | Composer | PSR-4 autoloading |
| **HTTP messages** | PSR-7 (`nyholm/psr7`) | framework-independent |
| **Middleware dispatcher** | PSR-15 (`relay/relay`) | auth, CORS, error-handling pipeline |
| **Routing** | `nikic/fast-route` | ultra-lightweight router |
| **DI container** | `php-di/php-di` (PSR-11) | constructor injection |
| **JWT** | `lcobucci/jwt` | never implement directly · pin the `alg` |
| **DB access** | PDO (prepared statements) | never assemble raw strings |
| **Migrations** | `robmorgan/phinx` | defined via `phinx.php` |
| **Env vars** | `vlucas/phpdotenv` | loads `.env` |
| **Input validation** | `respect/validation` | enforced at controller entry |
| **Rate limiting** | `symfony/rate-limiter` | brute-force defense |
| **Cache/queue** | Redis (`predis/predis`) | shared for cache and async queue |
| **API docs** | `zircote/swagger-php` (v5) | OpenAPI attributes → **RapiDoc** UI (`/api/docs`, API list on the left) |
| **Static analysis** | PHPStan (level 8) | across all of `src/` |
| **Code style** | PHP-CS-Fixer (PSR-12) | auto-formats before commit |
| **Testing** | PHPUnit | unit and integration |

> For auth design principles (Access/Refresh token separation, rotation, fixed algorithm, etc.), see the global [`~/.claude/php-rules/security.md`](~/.claude/php-rules/security.md).

## Local Environment Setup

```bash
cp .env.example .env      # copy .env, then set the required keys below
composer install
php bin/console migrate   # run migrations (phinx wrapper)
```

Required `.env` keys:

```env
# App
APP_ENV = local
APP_BASE_URL = http://localhost:8305/

# DB
DB_HOST = localhost
DB_NAME = aitessera
DB_USER = aitessera
DB_PASS =

# Redis
REDIS_HOST = 127.0.0.1
REDIS_PORT = 6379

# JWT (required — a random string of 32+ characters, for HS256)
JWT_SECRET = E39fksd4fsl90Adfk27fjdkAedkdfh
JWT_ACCESS_TTL  = 900       # in seconds (15 minutes)
JWT_REFRESH_TTL = 1209600   # in seconds (14 days)
```

> Secrets must **never be hardcoded in code or the repository**. In production, use AWS SSM Parameter
> Store / Secrets Manager, and never commit `.env`.

## Commands

```bash
composer serve                 # dev server — PHP built-in server (php -S 127.0.0.1:8305 -t public, tessera.test)
composer test                 # run PHPUnit alone
composer analyse              # run PHPStan alone
composer cs-fix               # auto-format with PHP-CS-Fixer
composer check                # cs-check + PHPStan + PHPUnit in sequence
php bin/console <command>      # CLI entry point (migrations, queue consumers, etc.)
```

## Directory Conventions

Since there is no framework, the structure is defined directly. Only the **front controller
(`public/index.php`)** is exposed to the web; everything else lives under `src/`.

| Path | Purpose |
|------|------|
| `public/index.php` | the sole entry point (front controller) · web server DocumentRoot |
| `src/Controller/` | HTTP request handling — keep thin |
| `src/Service/` | business logic · transaction management |
| `src/Repository/` | PDO-based data access layer |
| `src/Middleware/` | PSR-15 middleware (`JwtAuthMiddleware`, etc.) |
| `src/Domain/` | DTOs (`readonly`) · enums · domain models |
| `src/Exception/` | domain exceptions |
| `src/Support/` | shared utilities (JWT, DB connection, queue, mail, response, etc.) |
| `src/Console/` | CLI workers such as queue consumers (`ProcessMailQueue`, `ProcessLogQueue`) |
| `src/OpenApi/Schema/` | reusable OpenAPI schema components (docs-only classes) |
| `config/` | container definitions · route definitions · config loading |
| `migrations/` | phinx migrations |
| `bin/console` | CLI entry point (`migrate`, `seed:run`, `mail:work`, `log:work`, `operator:create`, …) — `php bin/console list` |
| `var/` | runtime output (logs, cache) — not tracked by git |
| `docs/` | project documentation |
| `legacy-source/` | legacy source kept for reference (do not add to git) |

## Core Architecture Patterns

Details in `.claude/rules/architecture.md` — auto-loads when working under `app/` or `tests/`.

## Verification Gates / CI / CD

Details in `.claude/rules/ci-cd.md` — auto-loads when working under `.github/`. Verify locally; CI runs on deploy PRs.

## Cloud/Infrastructure (Reference)

- **Default AWS stack**: ECS (Fargate) + RDS + ElastiCache (Redis) + SQS
- **Secrets management**: never commit `.env` — use AWS SSM Parameter Store / Secrets Manager
- **Logs**: aim for structured (JSON) logging
- **Health check**: recommended to provide a `GET /health` endpoint (including DB/cache connection status)
