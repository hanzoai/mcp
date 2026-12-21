/**
 * hanzo — Unified Hanzo Cloud platform router (HIP-0300).
 *
 * Absorbs `auth`, `vault` (`kms` / `vault`), and `connectors` (`connection`),
 * alongside `describe` and all 120+ generated `catalog.json` fleet subsystems.
 */

import { Tool } from '../../types/index.js';
import { APP_ACTIONS, handleAppRegistryAction } from '../app-registry.js';
import { cloudTools } from '../cloud.js';
import { connectorsTool } from '../connectors.js';
import { crmTool, CRM_ACTIONS } from '../crm.js';
import { envHanzoKey, hanzoClaims, liveHanzoIdentities, NO_KEY, resolveHanzoToken } from '../hanzo-auth.js';
import { vaultTool } from '../vault.js';

const cloudToolMap = new Map(cloudTools.map((t) => [t.name, t]));
const VAULT_ACTIONS = ['status', 'list', 'seal', 'sync_lastpass', 'totp', 'browser_login'];
const CONNECTOR_ACTIONS = ['list', 'request', 'view', 'act', 'configure'];
const AUTH_ACTIONS = ['whoami', 'list'];
const AUTH_MEANT: Record<string, string> = {
  show: 'use `whoami`',
  status: 'use `whoami`',
  me: 'use `whoami`',
  ls: 'use `list`',
  login: 'the hanzo CLI signs in: run `hanzo auth login`',
  logout: 'the hanzo CLI signs out: run `hanzo auth logout`',
  refresh: 'the hanzo CLI refreshes: run `hanzo auth token`',
  token: 'a token never reaches an agent; the hanzo CLI prints it: `hanzo auth token`',
};

const RESOURCES = [...new Set(['apps', 'auth', 'vault', 'connectors', 'crm', ...cloudTools.map((t) => t.name)])].sort();

function envelope(data: any, action: string) {
  return { content: [{ type: 'text' as const, text: JSON.stringify({ ok: true, data, error: null, meta: { tool: 'hanzo', action } }, null, 2) }] };
}

function fail(code: string, message: string) {
  return { content: [{ type: 'text' as const, text: JSON.stringify({ ok: false, data: null, error: { code, message }, meta: { tool: 'hanzo' } }, null, 2) }], isError: true };
}

function keyPrefix(k: string): string {
  if (k.startsWith('sk-')) return 'sk-…';
  if (k.startsWith('pk-')) return 'pk-…';
  return '…';
}

/** Who is acting, and how that was decided. Never a token: a key is its prefix. */
function whoami() {
  const envKey = envHanzoKey();
  if (envKey) return { authenticated: true, source: 'env', key: keyPrefix(envKey) };
  const token = resolveHanzoToken();
  if (!token) return { authenticated: false, source: null, message: NO_KEY };
  const claims = hanzoClaims(token) ?? {};
  const claim = (k: string): string | null => (typeof claims[k] === 'string' && claims[k] ? claims[k] : null);
  const active = liveHanzoIdentities()?.find((i) => i.active)?.key;
  return {
    authenticated: true,
    source: 'login',
    identity: active ?? (claim('owner') && claim('name') ? `${claim('owner')}/${claim('name')}` : null),
    email: claim('email'),
    name: claim('displayName') ?? claim('name'),
    org: claim('owner'),
    orgs: Array.isArray(claims.orgs) ? claims.orgs : [],
  };
}

export const hanzoTool: Tool = {
  name: 'hanzo',
  description:
    'Hanzo Cloud platform router: resource names a subsystem (apps for 99-app discovery/launch, auth, iam, kms/vault, connectors, crm, platform, compute, billing, s3, social, and all 120+ fleet services), action one of its operations, args its arguments. ' +
    'No resource lists the subsystems; no action lists the resource\'s actions; ' +
    'resource "describe" with args {subsystem, op} says what an operation takes.',
  inputSchema: {
    type: 'object',
    properties: {
      resource: { type: 'string', enum: RESOURCES, description: 'The fleet subsystem to act on (alias: service), or describe.' },
      service: { type: 'string', description: 'Alias for resource.' },
      action: { type: 'string', description: 'The operation to run.' },
      args: { type: 'object', description: "The operation's own arguments." },
    },
    required: [],
  },
  handler: async (rawInput: any = {}) => {
    try {
      if (rawInput !== undefined && (rawInput === null || typeof rawInput !== 'object' || Array.isArray(rawInput))) {
        return fail('INVALID_ARGS', 'Tool arguments must be an object.');
      }
      const { resource, service, action, args = {}, ...stray }: any = rawInput ?? {};
      const target = String(resource ?? service ?? '').trim();
      if (!target) {
        return envelope(
          {
            resources: RESOURCES,
            hint: 'Call hanzo(resource="graph") to see that resource\'s actions',
          },
          'list',
        );
      }

      const normalized = target.toLowerCase() === 'connection' ? 'connectors' : target;

      if (normalized === 'apps') {
        if (!action) {
          return envelope({ resource: 'apps', actions: [...APP_ACTIONS] }, 'help');
        }
        const extra = Object.keys(stray);
        if (extra.length || typeof args !== 'object' || args === null || Array.isArray(args)) {
          return fail('INVALID_ARGS', `Pass the arguments as one object in args${extra.length ? `, not in ${extra.join(', ')}` : ''}.`);
        }
        return handleAppRegistryAction(String(action), args, 'hanzo');
      }

      if (normalized === 'auth') {
        if (!action) {
          return envelope({ resource: 'auth', actions: AUTH_ACTIONS }, 'help');
        }
        if (typeof action !== 'string' || !AUTH_ACTIONS.includes(action)) {
          const word = String(action);
          const hint = AUTH_MEANT[word] ? `; ${AUTH_MEANT[word]}` : '';
          return fail('INVALID_ARGS', `auth: no verb \`${word}\`${hint}. Verbs: ${AUTH_ACTIONS.join(', ')}`);
        }
        if (action === 'list') {
          const identities = liveHanzoIdentities();
          if (identities === null) {
            return fail('NOT_AUTHENTICATED', 'the `hanzo` CLI did not list identities: install it from hanzo.sh and run `hanzo auth login`');
          }
          return envelope({ identities, active: identities.find((i) => i.active)?.key ?? null }, action);
        }
        return envelope(whoami(), action);
      }

      if (normalized === 'vault' || (normalized === 'kms' && action && VAULT_ACTIONS.includes(action))) {
        if (!action) {
          return envelope({ resource: 'vault', actions: VAULT_ACTIONS }, 'help');
        }
        return vaultTool.handler({ ...(typeof args === 'object' && args ? args : {}), action });
      }

      if (normalized === 'connectors') {
        if (!action) {
          return envelope({ resource: 'connectors', actions: CONNECTOR_ACTIONS }, 'help');
        }
        return connectorsTool.handler({ ...(typeof args === 'object' && args ? args : {}), action });
      }

      if (normalized === 'crm') {
        if (!action) {
          return envelope({ resource: 'crm', actions: [...CRM_ACTIONS] }, 'help');
        }
        return crmTool.handler({ ...(typeof args === 'object' && args ? args : {}), action });
      }

      if (normalized === 'provider' && typeof action === 'string') {
        const normAction = action.trim().toLowerCase().replace(/-/g, '_');
        if (normAction === 'get_connection_by_id_token') {
          return fail(
            'WITHHELD',
            "a connection's token stays with the cloud broker; run the call through it with hanzo resource=broker action=use",
          );
        }
      }

      const tool = cloudToolMap.get(normalized);
      if (!tool) return fail('NOT_FOUND', `Unknown resource: ${target}. Available: ${RESOURCES.join(', ')}`);

      const extra = Object.keys(stray);
      if (extra.length || typeof args !== 'object' || args === null || Array.isArray(args)) {
        return fail('INVALID_ARGS', `Pass the arguments as one object in args${extra.length ? `, not in ${extra.join(', ')}` : ''}.`);
      }

      if (normalized === 'describe') return await tool.handler(args);

      if (!action) {
        return envelope(
          {
            resource: normalized,
            actions: tool.inputSchema.properties.op?.enum ?? [],
            hint:
              `Call hanzo(resource="describe", args={subsystem: "${normalized}", op: "<action>"}) to read what one takes, ` +
              `then hanzo(resource="${normalized}", action="<action>", args={...})`,
          },
          'help',
        );
      }

      return await tool.handler({ op: action, input: args });
    } catch (error: any) {
      return fail('ERROR', error.message);
    }
  },
};
