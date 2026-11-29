---
title: "The public site is a demo, so the operator demo account is shown on the landing page with one-click login"
author: Byunjongwon
date: 2026-11-29
branch: feature/rust-landing-page
cost: { minutes: 13, tokens: 199604 }
id: l-5e6b7eda
scope: repo
status: active
src: agent
touches:
  - rust/README.md
  - rust/src/config.rs
  - rust/src/http.rs
  - rust/src/main.rs
  - rust/src/site.rs
  - rust/src/state.rs
  - rust/static/app.html
  - rust/static/landing.html
  - resources/landing.html
---

## Decided
- The owner treats tessera.aivance.kr as a demo site. The landing page shows the dev-seeded operator account (admin@aivance.test, affiliation aivance) with its password and offers a one-click login into the test web app.
- The password is never put in a URL. The landing button goes to /app/login?demo=1, and the login screen fills in the account from a constant and submits it.

## Tried and ruled out
- A separate member-role (role=3) demo account: safer, but the owner chose the operator account so visitors can see the admin screens.
- A link with no credentials: did not meet the request for instant access.

## Watch out
- Anyone can sign in as an operator: list, edit and create accounts. Keep only demo data in that database. If real users are ever onboarded, remove the DEMO constant and the landing demo box first.
- The earlier rule "never run seed:run in production" assumed this account must not exist on the server. On this demo server the account is expected to exist.

In the code:
- rust/static/landing.html (demo box, /app/login?demo=1 links)
- rust/static/app.html (DEMO constant, "데모 계정으로 로그인" button, auto-submit on ?demo=1)
- PR aivance-kr/AITessera#113
