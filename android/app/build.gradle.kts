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
val appVersionCode: Int = run {
    val m = Regex("""^(\d+)\.(\d+)\.(\d+)(-.+)?$""").matchEntire(appVersion)
        ?: error("version $appVersion is not SemVer")
    val (major, minor, patch) = m.destructured
    require(minor.toInt() < 1000 && patch.toInt() < 1000) { "minor and patch must be below 1000" }
    // The 10,000 keeps 0.1.0 above the 0.2.0 to 0.6.0 test builds that were already installed.
    10_000 + major.toInt() * 1_000_000 + minor.toInt() * 1_000 + patch.toInt()
}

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
