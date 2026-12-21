/**
 * Conformance test suite for HIP-0300 / HIP-1418 99-App Unified MCP Discovery,
 * Launch, Honest Coverage, Entitlement/Scope, Local-vs-Cloud Transport,
 * Local Enrollment/Idempotency/Revocation, and Science Research API (Issue #82).
 */

import { describe, it, expect, beforeEach, afterEach, jest } from '@jest/globals';
import * as fs from 'node:fs/promises';
import * as os from 'node:os';
import * as path from 'node:path';
import { createMCPServer } from '../../src/index.js';
import {
  APP_ACTIONS,
  APP_CATALOG,
  APP_RUNTIME_BINDINGS,
  CANONICAL_TOOL_NAMES,
  getAppCoverage,
  getConfiguredTools,
  hanzoTool,
  researchTool,
  workspaceTool,
} from '../../src/tools/index.js';
import fleetCatalog from '../../src/tools/catalog.json';

const fleet = fleetCatalog as Record<string, { ops: string[] }>;

function parseEnvelope(result: any) {
  expect(result).toBeDefined();
  expect(Array.isArray(result.content)).toBe(true);
  expect(typeof result.content[0]?.text).toBe('string');
  return JSON.parse(result.content[0].text);
}

describe('HIP-0300 / HIP-1418 99-App Unified MCP Discovery & Launch Registry (Issue #82)', () => {
  let tmpDir: string;
  let prevGrantsPath: string | undefined;
  let prevApiKey: string | undefined;

  beforeEach(async () => {
    tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), 'hanzo-mcp-99-apps-'));
    prevGrantsPath = process.env.HANZO_APP_GRANTS_PATH;
    process.env.HANZO_APP_GRANTS_PATH = path.join(tmpDir, 'app-grants.json');
    prevApiKey = process.env.HANZO_API_KEY;
    delete process.env.HANZO_API_KEY;
  });

  afterEach(async () => {
    if (prevGrantsPath === undefined) delete process.env.HANZO_APP_GRANTS_PATH;
    else process.env.HANZO_APP_GRANTS_PATH = prevGrantsPath;
    if (prevApiKey === undefined) delete process.env.HANZO_API_KEY;
    else process.env.HANZO_API_KEY = prevApiKey;
    await fs.rm(tmpDir, { recursive: true, force: true });
  });

  describe('1. Canonical 99-App Catalog Parity & 21-Tool Surface Discipline', () => {
    it('loads all 99 canonical HIP-1418 apps across 11 suites of 9 with unique IDs and HIPs', () => {
      expect(APP_CATALOG.schema_version).toBe('1.0.0');
      expect(APP_CATALOG.initial_count).toBe(99);
      expect(APP_CATALOG.apps).toHaveLength(99);

      const numbers = APP_CATALOG.apps.map((a) => a.number);
      expect(numbers).toEqual(Array.from({ length: 99 }, (_, i) => i + 1));

      const ids = new Set(APP_CATALOG.apps.map((a) => a.id));
      expect(ids.size).toBe(99);

      const suites = new Map<string, number>();
      for (const app of APP_CATALOG.apps) {
        suites.set(app.suite, (suites.get(app.suite) ?? 0) + 1);
        expect(app.hip).toMatch(/^HIP-\d{4}$/);
      }
      expect(suites.size).toBe(11);
      for (const [, count] of suites) {
        expect(count).toBe(9);
      }
    });

    it('preserves the exact 21 canonical top-level tools without registering fake per-app tools', async () => {
      const tools = getConfiguredTools({});
      expect(tools.map((t) => t.name)).toEqual([...CANONICAL_TOOL_NAMES]);
      expect(tools).toHaveLength(21);

      const server = await createMCPServer({ name: 'test-99-apps', version: '1.0.0' });
      expect(server.tools).toHaveLength(21);
      // Must NOT register unimplemented per-app top-level tools
      for (const fakeName of ['docs', 'sheets', 'slides', 'pdf', 'film', 'cad', '3d', 'maps', 'apps_list']) {
        expect(server.tools.some((t) => t.name === fakeName)).toBe(false);
      }
    });

    it('every runtime binding references only real canonical tools and real catalog.json subsystems', () => {
      const canonicalSet = new Set<string>(CANONICAL_TOOL_NAMES);
      const fleetSet = new Set<string>(Object.keys(fleet));
      const appIdSet = new Set<string>(APP_CATALOG.apps.map((a) => a.id));

      for (const [appId, binding] of Object.entries(APP_RUNTIME_BINDINGS)) {
        expect(appIdSet.has(appId)).toBe(true);
        for (const ct of binding.canonical_tools ?? []) {
          expect(canonicalSet.has(ct.tool)).toBe(true);
          expect(ct.actions.length).toBeGreaterThan(0);
        }
        for (const sub of binding.fleet_subsystems ?? []) {
          expect(fleetSet.has(sub)).toBe(true);
          expect(fleet[sub].ops.length).toBeGreaterThan(0);
        }
        if (binding.fleet_op_filter) {
          for (const [sub, allowed] of Object.entries(binding.fleet_op_filter)) {
            expect(fleetSet.has(sub)).toBe(true);
            for (const op of allowed) {
              expect(fleet[sub].ops).toContain(op);
            }
          }
        }
      }
    });
  });

  describe('2. Honest Coverage Audit (Section 13 — Zero Fake / Placeholder Tools)', () => {
    it('reports exact truthful live / beta / planned coverage totaling 99 apps', async () => {
      const wsRes = await workspaceTool.handler({ action: 'app_coverage' });
      expect(wsRes.isError).toBeFalsy();
      const body = parseEnvelope(wsRes);
      expect(body.ok).toBe(true);

      const data = body.data;
      expect(data.total_apps).toBe(99);
      expect(data.counts.live + data.counts.beta + data.counts.planned).toBe(99);
      expect(data.counts.live).toBeGreaterThan(0);
      expect(data.counts.beta).toBeGreaterThan(0);
      expect(data.counts.planned).toBeGreaterThan(0);
      expect(data.honesty_guarantee).toEqual({
        advertises_unimplemented_tools: false,
        placeholder_tools_registered: 0,
        top_level_canonical_tool_count: 21,
      });

      // Exact same output via hanzo(resource="apps", action="app_coverage")
      const hzRes = await hanzoTool.handler({ resource: 'apps', action: 'app_coverage', args: {} });
      expect(hzRes.isError).toBeFalsy();
      const hzBody = parseEnvelope(hzRes);
      expect(hzBody.data).toEqual(data);
    });

    it('never advertises unimplemented tools or operation schemas for planned apps', async () => {
      const plannedSamples = ['docs', 'sheets', 'slides', 'pdf', 'film', 'sound', 'cad', '3d', 'maps', 'calendar'];
      for (const appId of plannedSamples) {
        const infoRes = await workspaceTool.handler({ action: 'app_info', app_id: appId });
        expect(infoRes.isError).toBeFalsy();
        const info = parseEnvelope(infoRes).data;

        expect(info.id).toBe(appId);
        expect(info.coverage).toBe('planned');
        expect(info.transport).toBe('none');
        expect(info.implemented_tools).toEqual([]);
        expect(info.implemented_fleet_subsystems).toEqual([]);
        expect(info.implemented_operation_count).toBe(0);
        expect(info.implemented_operations).toEqual([]);
        expect(info.operation_schema).toBeNull();
        expect(info.launch.app_url).toBe(`https://hanzo.app/${appId}`);
        expect(info.launch.web_url).toBe(`https://hanzo.ai/${appId}`);
        expect(info.launch.deep_link).toBe(`hanzo://${appId}`);
        expect(info.launch.hip_url).toMatch(/^https:\/\/hips\.hanzo\.ai\/hip-\d{4}$/);

        // Routing a planned app returns honest routable=false + launch deep links
        const routeRes = await workspaceTool.handler({ action: 'app_route', app_id: appId });
        expect(routeRes.isError).toBeFalsy();
        const route = parseEnvelope(routeRes).data;
        expect(route.routable).toBe(false);
        expect(route.coverage).toBe('planned');
        expect(route.implemented_tools).toEqual([]);
        expect(route.operation_schema).toBeNull();
        expect(route.launch.app_url).toBe(`https://hanzo.app/${appId}`);

        // Demanding a fake editing operation on a planned app fails with NOT_IMPLEMENTED
        const fakeOpRes = await workspaceTool.handler({ action: 'app_route', app_id: appId, op: 'edit_document' });
        expect(fakeOpRes.isError).toBe(true);
        expect(parseEnvelope(fakeOpRes).error.code).toBe('NOT_IMPLEMENTED');
      }
    });

    it('derives operation counts and JSON schemas dynamically from catalog.json without hand-copied inventories', async () => {
      const res = await workspaceTool.handler({ action: 'app_info', app_id: 'forms' });
      expect(res.isError).toBeFalsy();
      const info = parseEnvelope(res).data;

      expect(info.coverage).toBe('live');
      expect(info.implemented_fleet_subsystems).toEqual(['form']);
      expect(info.implemented_operation_count).toBe(fleet.form.ops.length);
      expect(info.operation_schema).toBeTruthy();
      expect(info.operation_schema.properties.op.enum).toHaveLength(fleet.form.ops.length);
      expect(info.operation_schema.properties.op.enum).toContain('hanzo.form.create_form');
    });
  });

  describe('3. Discovery Filtering, Entitlement & Scope Enforcement', () => {
    it('supports apps_list filtering by suite, coverage, transport, query, and implemented_only', async () => {
      const allRes = await workspaceTool.handler({ action: 'apps_list' });
      expect(parseEnvelope(allRes).data.count).toBe(99);

      const sciRes = await workspaceTool.handler({ action: 'apps_list', suite: 'Science & Engineering' });
      const sciData = parseEnvelope(sciRes).data;
      expect(sciData.count).toBe(9);
      expect(sciData.apps.map((a: any) => a.id)).toContain('research');
      expect(sciData.apps.map((a: any) => a.id)).toContain('science');

      const implRes = await workspaceTool.handler({ action: 'apps_list', implemented_only: true });
      const implData = parseEnvelope(implRes).data;
      const cov = await getAppCoverage();
      expect(implData.count).toBe(cov.counts.live + cov.counts.beta);
      expect(implData.apps.every((a: any) => a.coverage !== 'planned')).toBe(true);

      const queryRes = await workspaceTool.handler({ action: 'apps_list', query: 'HIP-1111' });
      expect(parseEnvelope(queryRes).data.apps.map((a: any) => a.id)).toEqual(['captable']);
    });

    it('enforces read vs write scopes on discovery and routing', async () => {
      // Read-only scope for forms: discovery exposes only read ops
      const infoRes = await workspaceTool.handler({
        action: 'app_info',
        app_id: 'forms',
        scopes: ['app:forms:read'],
      });
      const info = parseEnvelope(infoRes).data;
      expect(info.implemented_operation_count).toBeGreaterThan(0);
      expect(info.implemented_operations.every((o: any) => o.access === 'read')).toBe(true);
      expect(info.operation_schema.properties.op.enum).not.toContain('hanzo.form.create_form');

      // Read-only caller attempting write op create_form -> SCOPE_DENIED
      const writeDeny = await workspaceTool.handler({
        action: 'app_route',
        app_id: 'forms',
        op: 'create_form',
        scopes: ['app:forms:read'],
      });
      expect(writeDeny.isError).toBe(true);
      expect(parseEnvelope(writeDeny).error.code).toBe('SCOPE_DENIED');

      // Caller with write scope -> allowed
      const writeOk = await workspaceTool.handler({
        action: 'app_route',
        app_id: 'forms',
        op: 'create_form',
        scopes: ['app:forms:write'],
      });
      expect(writeOk.isError).toBeFalsy();
      const routed = parseEnvelope(writeOk).data;
      expect(routed.routable).toBe(true);
      expect(routed.dispatch.tool).toBe('hanzo');
      expect(routed.dispatch.arguments.resource).toBe('form');
      expect(routed.dispatch.arguments.action).toBe('create_form');
      expect(routed.dispatch.describe_call).toEqual({
        tool: 'hanzo',
        arguments: { resource: 'describe', args: { subsystem: 'form', op: 'create_form' } },
      });

      // Unrelated app scope -> SCOPE_DENIED
      const crossAppDeny = await workspaceTool.handler({
        action: 'app_route',
        app_id: 'billing',
        scopes: ['app:memory:read'],
      });
      expect(crossAppDeny.isError).toBe(true);
      expect(parseEnvelope(crossAppDeny).error.code).toBe('SCOPE_DENIED');
    });

    it('enforces entitlement boundaries between free local apps and cloud-required apps', async () => {
      // Free entitlement can route local memory app
      const localOk = await workspaceTool.handler({
        action: 'app_route',
        app_id: 'memory',
        entitlements: ['free'],
      });
      expect(localOk.isError).toBeFalsy();
      expect(parseEnvelope(localOk).data.dispatch.tool).toBe('memory');

      // Free-only entitlement cannot route cloud-only billing app -> ENTITLEMENT_DENIED
      const cloudDeny = await workspaceTool.handler({
        action: 'app_route',
        app_id: 'billing',
        entitlements: ['free'],
      });
      expect(cloudDeny.isError).toBe(true);
      expect(parseEnvelope(cloudDeny).error.code).toBe('ENTITLEMENT_DENIED');

      // Cloud or founders entitlement allows billing
      const cloudOk = await workspaceTool.handler({
        action: 'app_route',
        app_id: 'billing',
        entitlements: ['founders'],
      });
      expect(cloudOk.isError).toBeFalsy();
      expect(parseEnvelope(cloudOk).data.routable).toBe(true);
    });
  });

  describe('4. Local-vs-Cloud Transport Resolution', () => {
    it('routes hybrid apps local-first under auto, and honors explicit local vs cloud selection', async () => {
      // git is hybrid (local git tool + cloud git subsystem)
      const autoRes = await workspaceTool.handler({ action: 'app_route', app_id: 'git', transport: 'auto' });
      expect(autoRes.isError).toBeFalsy();
      expect(parseEnvelope(autoRes).data.transport_selected).toBe('local');
      expect(parseEnvelope(autoRes).data.dispatch.tool).toBe('git');

      const cloudRes = await workspaceTool.handler({ action: 'app_route', app_id: 'git', transport: 'cloud' });
      expect(cloudRes.isError).toBeFalsy();
      expect(parseEnvelope(cloudRes).data.transport_selected).toBe('cloud');
      expect(parseEnvelope(cloudRes).data.dispatch.tool).toBe('hanzo');
      expect(parseEnvelope(cloudRes).data.dispatch.arguments.resource).toBe('git');

      // memory is local-only -> transport=cloud rejected with TRANSPORT_UNAVAILABLE
      const memCloud = await workspaceTool.handler({ action: 'app_route', app_id: 'memory', transport: 'cloud' });
      expect(memCloud.isError).toBe(true);
      expect(parseEnvelope(memCloud).error.code).toBe('TRANSPORT_UNAVAILABLE');

      // billing is cloud-only -> transport=local rejected with TRANSPORT_UNAVAILABLE
      const billLocal = await workspaceTool.handler({ action: 'app_route', app_id: 'billing', transport: 'local' });
      expect(billLocal.isError).toBe(true);
      expect(parseEnvelope(billLocal).error.code).toBe('TRANSPORT_UNAVAILABLE');
    });

    it('reports truthful cloud_authenticated state in app_status', async () => {
      const unauth = parseEnvelope(await workspaceTool.handler({ action: 'app_status', app_id: 'research' })).data;
      expect(unauth.cloud_authenticated).toBe(false);
      expect(unauth.coverage).toBe('live');

      process.env.HANZO_API_KEY = 'sk-test-token';
      const auth = parseEnvelope(await workspaceTool.handler({ action: 'app_status', app_id: 'research' })).data;
      expect(auth.cloud_authenticated).toBe(true);
    });
  });

  describe('5. Explicit Local Enrollment, Credential Policy, Idempotency & Revocation', () => {
    it('requires explicit_consent=true and rejects credential extraction or limit bypass attempts', async () => {
      const noConsent = await workspaceTool.handler({
        action: 'app_enroll',
        app_id: 'git',
        scopes: ['app:git:read'],
      });
      expect(noConsent.isError).toBe(true);
      expect(parseEnvelope(noConsent).error.code).toBe('CONSENT_REQUIRED');

      // Reject credential extraction payloads
      for (const badMeta of [
        { api_key: 'sk-stolen' },
        { cookie: 'session=abc' },
        { extract_credentials: true },
        { bypass_limits: true },
        { nested: { refresh_token: 'tok' } },
      ]) {
        const res = await workspaceTool.handler({
          action: 'app_enroll',
          app_id: 'git',
          explicit_consent: true,
          scopes: ['app:git:read'],
          metadata: badMeta,
        });
        expect(res.isError).toBe(true);
        expect(parseEnvelope(res).error.code).toBe('CREDENTIAL_POLICY_VIOLATION');
      }

      // Reject remote non-localhost endpoints
      const remoteRes = await workspaceTool.handler({
        action: 'app_enroll',
        app_id: 'git',
        explicit_consent: true,
        scopes: ['app:git:read'],
        local_endpoint: 'https://evil.example.com/relay',
      });
      expect(remoteRes.isError).toBe(true);
      expect(parseEnvelope(remoteRes).error.code).toBe('INVALID_ARGS');
    });

    it('enforces idempotency keys on enrollment and detects conflicting replays', async () => {
      const first = await workspaceTool.handler({
        action: 'app_enroll',
        app_id: 'git',
        explicit_consent: true,
        scopes: ['app:git:read'],
        local_endpoint: 'http://127.0.0.1:9400',
        idempotency_key: 'enroll-git-001',
      });
      expect(first.isError).toBeFalsy();
      const firstData = parseEnvelope(first).data;
      expect(firstData.idempotent_replay).toBe(false);
      expect(firstData.grant.status).toBe('active');

      // Exact replay returns the same grant_id without duplicating
      const replay = await workspaceTool.handler({
        action: 'app_enroll',
        app_id: 'git',
        explicit_consent: true,
        scopes: ['app:git:read'],
        local_endpoint: 'http://127.0.0.1:9400',
        idempotency_key: 'enroll-git-001',
      });
      expect(replay.isError).toBeFalsy();
      const replayData = parseEnvelope(replay).data;
      expect(replayData.idempotent_replay).toBe(true);
      expect(replayData.grant.grant_id).toBe(firstData.grant.grant_id);

      // Reusing same key with different scopes -> IDEMPOTENCY_CONFLICT
      const conflict = await workspaceTool.handler({
        action: 'app_enroll',
        app_id: 'git',
        explicit_consent: true,
        scopes: ['app:git:write'],
        local_endpoint: 'http://127.0.0.1:9400',
        idempotency_key: 'enroll-git-001',
      });
      expect(conflict.isError).toBe(true);
      expect(parseEnvelope(conflict).error.code).toBe('IDEMPOTENCY_CONFLICT');
    });

    it('enforces revocation immediately across app_status and app_route, and keeps planned apps honest', async () => {
      // Enrolling a planned app does NOT fabricate tools
      const plannedEnroll = await workspaceTool.handler({
        action: 'app_enroll',
        app_id: 'docs',
        explicit_consent: true,
        scopes: ['app:docs:read'],
      });
      expect(plannedEnroll.isError).toBeFalsy();
      const plannedData = parseEnvelope(plannedEnroll).data;
      expect(plannedData.coverage).toBe('planned');
      expect(plannedData.implemented_tools).toEqual([]);

      // Enroll a live local app with read-only grant
      const enrollRes = await workspaceTool.handler({
        action: 'app_enroll',
        app_id: 'memory',
        explicit_consent: true,
        scopes: ['app:memory:read'],
        idempotency_key: 'enroll-mem-1',
      });
      const grantId = parseEnvelope(enrollRes).data.grant.grant_id;

      // Active grant authorizes read op and blocks write op
      const readOk = await workspaceTool.handler({
        action: 'app_route',
        app_id: 'memory',
        op: 'recall',
        grant_id: grantId,
      });
      expect(readOk.isError).toBeFalsy();

      const writeDenied = await workspaceTool.handler({
        action: 'app_route',
        app_id: 'memory',
        op: 'store',
        grant_id: grantId,
      });
      expect(writeDenied.isError).toBe(true);
      expect(parseEnvelope(writeDenied).error.code).toBe('SCOPE_DENIED');

      // Revoke the grant
      const revRes = await workspaceTool.handler({
        action: 'app_revoke',
        grant_id: grantId,
        reason: 'user revoked session',
      });
      expect(revRes.isError).toBeFalsy();
      expect(parseEnvelope(revRes).data.revoked_count).toBe(1);
      expect(parseEnvelope(revRes).data.already_revoked).toBe(false);

      // Revoking a second time is idempotent
      const revAgain = await workspaceTool.handler({ action: 'app_revoke', grant_id: grantId });
      expect(revAgain.isError).toBeFalsy();
      expect(parseEnvelope(revAgain).data.already_revoked).toBe(true);

      // app_status reflects revocation immediately
      const statusData = parseEnvelope(await workspaceTool.handler({ action: 'app_status', app_id: 'memory' })).data;
      expect(statusData.enrollment.status).toBe('revoked');

      // Routing with revoked grant_id fails immediately with GRANT_REVOKED
      const afterRevoke = await workspaceTool.handler({
        action: 'app_route',
        app_id: 'memory',
        op: 'recall',
        grant_id: grantId,
      });
      expect(afterRevoke.isError).toBe(true);
      expect(parseEnvelope(afterRevoke).error.code).toBe('GRANT_REVOKED');
    });
  });

  describe('6. Science & Evolution Operations via Existing Research API (/v1/research/*)', () => {
    it('routes science candidate, lineage, evaluation, replication, evidence, and release_status actions to existing Research API', async () => {
      process.env.HANZO_API_KEY = 'sk-science-test';
      const calls: Array<{ url: string; method: string; headers: Record<string, string>; body?: string }> = [];
      const realFetch = globalThis.fetch;
      (globalThis as any).fetch = jest.fn(async (url: string, init: any = {}) => {
        calls.push({
          url: String(url),
          method: init.method || 'GET',
          headers: init.headers || {},
          body: init.body,
        });
        return {
          ok: true,
          text: async () => JSON.stringify({ status: 'ok', url }),
        };
      });

      try {
        // 1. Candidate creation with Idempotency-Key (canonical one-way subaction=create)
        const candRes = await researchTool.handler({
          action: 'candidates',
          subaction: 'create',
          idempotency_key: 'cand-prop-1',
          body: { title: 'Candidate A', hypothesis_id: 'hyp-1' },
        });
        expect(candRes.isError).toBeFalsy();

        // 2. Lineage query (evidence dependents)
        const linRes = await researchTool.handler({ action: 'lineage', id: 'ev-123' });
        expect(linRes.isError).toBeFalsy();

        // 3. Canonical paired run comparison
        const evalRes = await researchTool.handler({
          action: 'compare',
          baseline: 'run-1',
          candidate: 'run-2',
        });
        expect(evalRes.isError).toBeFalsy();

        // 4. Replication of a claim
        const repRes = await researchTool.handler({
          action: 'replicate',
          id: 'claim-42',
          idempotency_key: 'rep-42',
          body: { seed: 7 },
        });
        expect(repRes.isError).toBeFalsy();

        // 5. Evidence lookup
        const evRes = await researchTool.handler({ action: 'evidence', id: 'ev-123' });
        expect(evRes.isError).toBeFalsy();

        // 6. Release status (decisions)
        const relRes = await researchTool.handler({ action: 'release_status', kind: 'decisions' });
        expect(relRes.isError).toBeFalsy();

        expect(calls.map((c) => `${c.method} ${new URL(c.url).pathname}${new URL(c.url).search}`)).toEqual([
          'POST /v1/research/candidates',
          'GET /v1/research/evidence/ev-123/dependents',
          'GET /v1/research/compare?a=run-1&b=run-2',
          'POST /v1/research/claims/claim-42/replicate',
          'GET /v1/research/evidence/ev-123',
          'GET /v1/research/decisions',
        ]);
        expect(calls[0].headers['Idempotency-Key']).toBe('cand-prop-1');
        expect(calls[3].headers['Idempotency-Key']).toBe('rep-42');
      } finally {
        (globalThis as any).fetch = realFetch;
      }
    });

    it('exposes science_api binding metadata on both science and research apps', async () => {
      const sci = parseEnvelope(await workspaceTool.handler({ action: 'app_info', app_id: 'science' })).data;
      expect(sci.coverage).toBe('live');
      expect(sci.science_api).toBeDefined();
      expect(sci.science_api.tool).toBe('research');
      expect(sci.science_api.actions).toEqual([
        'candidates',
        'lineage',
        'evaluations',
        'replicate',
        'evidence',
        'release_status',
      ]);
      expect(sci.implemented_fleet_subsystems).toEqual(['benchmark', 'experiment', 'research']);
    });
  });

  describe('7. hanzo(resource="apps") Parity & Argument Validation', () => {
    it('supports help discovery and strict args object validation via hanzo(resource="apps")', async () => {
      const help = parseEnvelope(await hanzoTool.handler({ resource: 'apps' }));
      expect(help.ok).toBe(true);
      expect(help.data.actions).toEqual([...APP_ACTIONS]);

      const strayErr = await hanzoTool.handler({ resource: 'apps', action: 'app_info', app_id: 'git' });
      expect(strayErr.isError).toBe(true);
      expect(parseEnvelope(strayErr).error.code).toBe('INVALID_ARGS');

      const okRes = await hanzoTool.handler({ resource: 'apps', action: 'app_info', args: { app_id: 'git' } });
      expect(okRes.isError).toBeFalsy();
      expect(parseEnvelope(okRes).data.id).toBe('git');
    });
  });
});
