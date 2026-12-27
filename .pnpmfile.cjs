// Vitest declares Vite as both dependency and optional peer. Resolve its
// own compatible Vite instead of binding the Web app's Vite 5 to Vitest.
exports.hooks = {
  readPackage(pkg) {
    if (pkg.name === 'vitest' && pkg.version === '4.1.9' && pkg.dependencies?.vite) {
      delete pkg.peerDependencies.vite
      delete pkg.peerDependenciesMeta?.vite
    }
    return pkg
  },
}
