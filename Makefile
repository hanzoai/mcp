.DEFAULT_GOAL := build
.PHONY: build test clean

build:
	pnpm exec tsc --noEmit && pnpm build

test:
	node --experimental-vm-modules node_modules/jest/bin/jest.js --ci test/cloud.test.ts test/security/ test/tools/science.test.ts

clean:
	rm -rf dist
