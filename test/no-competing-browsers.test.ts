import { describe, test, expect } from '@jest/globals';
import * as fs from 'fs';
import * as path from 'path';

const BANNED_PACKAGES = [
  'playwright',
  '@playwright/test',
  'playwright-core',
  'puppeteer',
  'puppeteer-core',
  'selenium-webdriver',
  'webdriverio',
  '@wdio/cli',
  'cypress',
  'browser-use',
  '@browserbasehq/stagehand',
  'chromedriver',
  'geckodriver',
];

const BANNED_SOURCE_PATTERNS = [
  /\bfrom\s+['"](?:@playwright\/|playwright|puppeteer|selenium-webdriver|webdriverio|cypress|@browserbasehq\/stagehand)/i,
  /\brequire\s*\(\s*['"](?:@playwright\/|playwright|puppeteer|selenium-webdriver|webdriverio|cypress|@browserbasehq\/stagehand)/i,
  /\bimport\s*\(\s*['"](?:@playwright\/|playwright|puppeteer|selenium-webdriver|webdriverio|cypress|@browserbasehq\/stagehand)/i,
  /mcr\.microsoft\.com\/playwright/i,
];

function walkFiles(dir: string, exts: Set<string>, out: string[] = []): string[] {
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === 'node_modules' || entry.name === 'dist' || entry.name === 'target' || entry.name === '.git') {
      continue;
    }
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      walkFiles(full, exts, out);
    } else if (exts.has(path.extname(entry.name))) {
      out.push(full);
    }
  }
  return out;
}

describe('Zero competing browser frameworks invariant', () => {
  const repoRoot = process.cwd();

  test('package.json declares zero competing browser dependencies or scripts', () => {
    const pkg = JSON.parse(fs.readFileSync(path.join(repoRoot, 'package.json'), 'utf8'));
    for (const section of ['dependencies', 'devDependencies', 'optionalDependencies', 'peerDependencies']) {
      const deps = pkg[section] ?? {};
      for (const banned of BANNED_PACKAGES) {
        expect(deps[banned]).toBeUndefined();
      }
    }
    const scriptsText = JSON.stringify(pkg.scripts ?? {}).toLowerCase();
    for (const banned of ['playwright', 'puppeteer', 'selenium', 'webdriverio', 'cypress', 'stagehand', 'chromedriver', 'geckodriver']) {
      expect(scriptsText).not.toContain(banned);
    }
  });

  test('Dockerfile, Cargo.toml, and pnpm-lock.yaml carry zero competing browser dependencies', () => {
    for (const rel of ['Dockerfile', 'rust/Cargo.toml', 'pnpm-lock.yaml']) {
      const full = path.join(repoRoot, rel);
      if (!fs.existsSync(full)) continue;
      const content = fs.readFileSync(full, 'utf8').toLowerCase();
      for (const banned of ['mcr.microsoft.com/playwright', 'playwright', 'puppeteer', 'selenium-webdriver', 'webdriverio', 'cypress', 'browser-use', 'stagehand', 'chromedriver', 'geckodriver']) {
        expect(content).not.toContain(banned);
      }
    }
  });

  test('src/ has no playwright-control.ts and zero competing browser imports', () => {
    expect(fs.existsSync(path.join(repoRoot, 'src/tools/playwright-control.ts'))).toBe(false);
    expect(fs.existsSync(path.join(repoRoot, 'src/tools/desktop-control.ts'))).toBe(true);

    const srcFiles = walkFiles(path.join(repoRoot, 'src'), new Set(['.ts', '.tsx', '.js', '.mjs', '.cjs']));
    for (const file of srcFiles) {
      const content = fs.readFileSync(file, 'utf8');
      for (const re of BANNED_SOURCE_PATTERNS) {
        expect(content).not.toMatch(re);
      }
    }
  });
});
