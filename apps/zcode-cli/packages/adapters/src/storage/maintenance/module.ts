/**
 * cli-storage-maintenance 模块清单（architecture-governance managed 模块）。
 * 层：adapters。修改 requires 时同步更新 architecture-policy.yaml（检查器会校验两者一致）。
 */
export const cliStorageMaintenanceModule = {
  id: "cli-storage-maintenance",
  requires: ["cli-session-data-files", "zcode-cli"],
  provides: ["cli-storage-maintenance"],
  publicEntrypoints: ["index.ts", "contract.ts", "model-io-retention.ts"],
} as const;
