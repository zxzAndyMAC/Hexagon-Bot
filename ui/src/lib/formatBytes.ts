// Human-readable byte size formatting for D20 debug logs and exported bundles.
const KB = 1024
const MB = 1024 * 1024
const GB = 1024 * 1024 * 1024

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  if (bytes < KB) return `${Math.round(bytes)} B`
  if (bytes < MB) {
    const val = bytes / KB
    return `${val % 1 === 0 ? val.toFixed(0) : val.toFixed(1)} KB`
  }
  if (bytes < GB) {
    const val = bytes / MB
    return `${val % 1 === 0 ? val.toFixed(0) : val.toFixed(1)} MB`
  }
  const val = bytes / GB
  return `${val % 1 === 0 ? val.toFixed(0) : val.toFixed(2)} GB`
}
