package com.octodroid.mobile.kernel

/**
 * Scoped app permission policy. An empty global list means unrestricted;
 * a non-empty per-token list narrows that token to exactly those packages.
 */
class AppScope(allowedPackages: Collection<String> = emptyList()) {
    private var allowed: Set<String> = normalize(allowedPackages)

    @Synchronized
    fun packages(): Set<String> = allowed

    @Synchronized
    fun isUnrestricted(): Boolean = allowed.isEmpty()

    @Synchronized
    fun update(packages: Collection<String>): Set<String> {
        allowed = normalize(packages)
        return allowed
    }

    @Synchronized
    fun allows(packageName: String): Boolean = matches(packageName, allowed)

    @Synchronized
    fun allows(packageName: String, tokenPackages: Collection<String>): Boolean {
        val tokenScope = normalize(tokenPackages)
        // Effective scope is the intersection of the device-wide allowlist and
        // the token's own allowlist. Empty means no restriction at that level.
        if (allowed.isNotEmpty() && !matches(packageName, allowed)) return false
        if (tokenScope.isNotEmpty() && !matches(packageName, tokenScope)) return false
        return true
    }

    @Synchronized
    fun isRestricted(tokenPackages: Collection<String>): Boolean =
        normalize(tokenPackages).isNotEmpty() || allowed.isNotEmpty()

    @Synchronized
    fun describe(tokenPackages: Collection<String>): String {
        val tokenScope = normalize(tokenPackages)
        val effective = when {
            allowed.isEmpty() -> tokenScope
            tokenScope.isEmpty() -> allowed
            else -> allowed.intersect(tokenScope)
        }
        return when {
            allowed.isEmpty() && tokenScope.isEmpty() -> "unrestricted"
            effective.isEmpty() -> "<none>"
            else -> effective.sorted().joinToString(",")
        }
    }

    fun toCsv(): String = packages().sorted().joinToString(",")

    private fun matches(packageName: String, scope: Set<String>): Boolean {
        if (scope.isEmpty()) return true
        val pkg = packageName.trim().lowercase()
        if (pkg.isEmpty()) return false
        return scope.any { it == pkg }
    }

    companion object {
        fun normalize(packages: Collection<String>): Set<String> = packages
            .asSequence()
            .map { it.trim().lowercase() }
            .filter { it.isNotEmpty() }
            .toSet()

        fun parseCsv(raw: String?): AppScope =
            AppScope(raw.orEmpty().split(',').map { it.trim() }.filter { it.isNotEmpty() })
    }
}
