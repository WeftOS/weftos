# ADR-015: Three-Property Web Architecture

**Date**: 2026-03-28
**Status**: Accepted — partially implemented
**Updated**: 2026-12-04
**Deciders**: Web Presence Strategy Team

## Context

WeaveLogic needs a web presence that serves three distinct audiences: buyers (CTOs, CEOs evaluating AI assessments), developers (technical evaluators, open-source contributors), and assessment clients (using the product). A single site mixing marketing copy with API documentation with product UI creates confusion and dilutes each audience's experience.

## Decision

Deploy three web properties with distinct purposes:

1. **weavelogic.ai** -- Marketing + product landing. Buyer journey: value proposition, assessment packages, pricing, case studies, technology overview for non-technical buyers. Next.js rewrite with corrected messaging (no fabricated social proof).

2. **weftos.weavelogic.ai** -- Platform documentation. Developer and technical evaluator audience. Fumadocs site with 56+ pages covering concepts, guides, reference, vision, and contributing. Subtle cross-link CTA: "Want us to analyze YOUR systems?"

3. **assess.weavelogic.ai** -- Assessment product app. Separate application with its own auth, data model, and user flows. Intake questionnaire, scoring, generated reports, admin dashboard.

## Consequences

### Positive
- Each property speaks its audience's language without mixing concerns
- Marketing site optimized for conversion; docs site optimized for depth
- Assessment app deployable and scalable independently
- Cross-linking creates a natural buyer journey: learn -> evaluate -> use

### Negative
- Three properties to maintain, deploy, and keep consistent
- Shared header/nav component needed for brand consistency
- DNS and hosting configuration for three subdomains

### Neutral
- Phased deployment: marketing site (week 1-2), docs site (week 2-3), assessment MVP (week 3-6)
- weavelogic.ai/technology page bridges buyers to the technical docs

## Deploy origin (operational)

Live vs planned deploy origins for each property are pinned in
[`docs/deployment/web-properties.md`](../deployment/web-properties.md)
(WEFT-474). Summary: `weavelogic.ai` and `weftos.weavelogic.ai` are live from
sibling marketing repo and this repo respectively; `assess.weavelogic.ai` is
**not deployed** (NXDOMAIN as of 2026-07-31) and originates from the sibling
`agentic_ai_assessor` project — not from weftos CI.

## Implementation status (2026-12-04)

- Two of the three properties are live, per the last recorded check (2026-10-27, `docs/deployment/web-properties.md:13-33`). `weavelogic.ai` returns HTTP 200 from the sibling marketing repo. `weftos.weavelogic.ai` returns HTTP 200 from this repo's `docs/src/` Fumadocs site on Vercel.
- `assess.weavelogic.ai` is still not deployed: no DNS answer (`docs/deployment/web-properties.md:19`). For now, assessment intake runs at `weavelogic.ai/assess` on the marketing property.
- This audit made no new live HTTP check. The status above relies on the 2026-10-27 record.
