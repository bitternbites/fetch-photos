plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

// The app's version is the Rust crate's SemVer version (rust/fetch-photos/Cargo.toml),
// so the library, the APK and the release tag always agree.
val appVersion: String = Regex("""(?m)^version\s*=\s*"([^"]+)"""")
    .find(rootProject.file("../rust/fetch-photos/Cargo.toml").readText())
    ?.groupValues?.get(1)
    ?: error("no version in Cargo.toml")
// versionCode is X * 1,000,000 + Y * 10,000 + Z * 100 + N. A release candidate
// X.Y.Z-rc.N uses its number N (1 to 98) and the release itself uses 99, so the
// release sorts after all of its candidates and installs over any of them.
fun versionCodeOf(version: String): Int {
    val m = Regex("""^(\d+)\.(\d+)\.(\d+)(?:-rc\.(\d+))?$""").matchEntire(version)
        ?: error("version $version is not X.Y.Z or X.Y.Z-rc.N")
    val (major, minor, patch, rc) = m.destructured
    val n = if (rc.isEmpty()) 99 else rc.toInt().also {
        require(it in 1..98) { "release candidate number must be 1 to 98" }
    }
    require(major.toInt() <= 2_000) { "major version must be at most 2000" }
    require(minor.toInt() <= 99 && patch.toInt() <= 99) { "minor and patch must be at most 99" }
    return major.toInt() * 1_000_000 + minor.toInt() * 10_000 + patch.toInt() * 100 + n
}

// These examples run on every build, so a change to the scheme cannot slip by.
mapOf(
    "0.1.0" to 10_099,
    "0.2.0-rc.1" to 20_001,
    "0.2.0-rc.2" to 20_002,
    "0.2.0" to 20_099,
    "0.2.1" to 20_199,
    "1.0.0" to 1_000_099,
).forEach { (version, code) ->
    check(versionCodeOf(version) == code) { "versionCode of $version is not $code" }
}
check(versionCodeOf("0.2.0") > 11_000) { "0.2.0 must install over the published 0.1.0 (11,000)" }
for (bad in listOf("0.2.0-rc.0", "0.2.0-rc.99", "0.2.0-beta.1", "0.100.0", "0.2")) {
    check(runCatching { versionCodeOf(bad) }.isFailure) { "$bad must be rejected" }
}

val appVersionCode: Int = versionCodeOf(appVersion)

val keystorePath: String? = System.getenv("FETCH_PHOTOS_KEYSTORE")

android {
    namespace = "app.fetchphotos"
    compileSdk = 35

    defaultConfig {
        applicationId = "app.fetchphotos"
        minSdk = 29
        targetSdk = 35
        versionCode = appVersionCode
        versionName = appVersion
        ndk { abiFilters += listOf("arm64-v8a", "armeabi-v7a") }
    }

    signingConfigs {
        if (keystorePath != null) {
            create("release") {
                storeFile = file(keystorePath)
                if (keystorePath.endsWith(".p12")) storeType = "PKCS12"
                storePassword = System.getenv("FETCH_PHOTOS_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("FETCH_PHOTOS_KEY_ALIAS") ?: "fetch-photos"
                keyPassword = System.getenv("FETCH_PHOTOS_KEY_PASSWORD") ?: System.getenv("FETCH_PHOTOS_KEYSTORE_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = if (keystorePath != null) signingConfigs.getByName("release") else signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    buildFeatures { compose = true }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2024.12.01")
    implementation(composeBom)
    implementation("androidx.fragment:fragment:1.8.5")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.foundation:foundation")
    // Google code scanner: Google's own scan screen, no camera permission needed.
    implementation("com.google.android.gms:play-services-code-scanner:16.1.0")
}
