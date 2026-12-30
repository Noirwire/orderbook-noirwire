/**
 * The upgrade in place from the build mainnet runs on the current layout, and the way
 * back to it from every state docs/LAUNCH.md's "Going back to the previous binary"
 * names: before any freeze, while frozen, after an abort, and after the switch to the
 * next layout (`tests/upgrade-rollback/story.ts`). Run by `make test-upgrade-rollback
 * UPGRADE_FROM=<the deployed commit's test-network program file>`.
 */
import "./upgrade-rollback/story";
