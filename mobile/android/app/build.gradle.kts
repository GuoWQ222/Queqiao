plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

// The Google Play build (-Pqueqiao.play=true; scripts/build_android.sh <debug|release> play): without Queqiao keyboard
// (KeyboardService, the accessibility service that sends the keys Android keeps for its own shortcuts), as Google Play
// restricts accessibility services that are not for people with disabilities. A property, not product flavors, so the
// usual build keeps its tasks (assembleDebug, lintDebug) and outputs (app/build/outputs/apk/debug); the Play build goes
// into a folder of its own (app/build-play), which neither overwrites the other's APK nor makes it build again.
val play = providers.gradleProperty("queqiao.play").orNull == "true"
if (play) layout.buildDirectory.set(layout.projectDirectory.dir("build-play"))

// A release for people (-Pqueqiao.unsigned=true; scripts/build_android.sh with QUEQIAO_UNSIGNED=1): built unsigned,
// then signed with the release keystore where that is kept (docs/DEVELOPMENT.md), so the keystore never goes to the
// build machine. Android installs an update over the app only when both are signed with the same key.
val unsigned = providers.gradleProperty("queqiao.unsigned").orNull == "true"

// The app's version is the workspace's (Cargo.toml's [workspace.package] version, which the desktop programs carry),
// so a release has one version everywhere and "Check for updates" compares the feed's with it. versionCode, which
// Android compares to refuse a downgrade: major * 10000 + minor * 100 + patch (minor and patch under 100).
val workspaceVersion: Triple<Int, Int, Int> = run {
    val cargo = rootProject.file("../../Cargo.toml")
    val pattern = Regex("version\\s*=\\s*\"(\\d{1,4})\\.(\\d{1,2})\\.(\\d{1,2})\"")
    var section = ""
    var found: Triple<Int, Int, Int>? = null
    for (line in cargo.readLines()) {
        val text = line.trim()
        if (text.startsWith("[")) {
            section = text
        } else if (section == "[workspace.package]" && Regex("version\\s*=.*").matches(text)) {
            val (major, minor, patch) = pattern.matchEntire(text)?.destructured
                ?: throw GradleException("$cargo: the workspace version is not major.minor.patch (minor and patch under 100): $text")
            found = Triple(major.toInt(), minor.toInt(), patch.toInt())
        }
    }
    found ?: throw GradleException("$cargo: no version in [workspace.package]")
}

android {
    namespace = "com.queqiao.app"
    compileSdk = 35

    defaultConfig {
        applicationId = "com.queqiao.app"
        minSdk = 26
        targetSdk = 35
        versionCode = workspaceVersion.first * 10000 + workspaceVersion.second * 100 + workspaceVersion.third
        versionName = "${workspaceVersion.first}.${workspaceVersion.second}.${workspaceVersion.third}"
        // The server a build is made for, as the desktop installers have it (QUEQIAO_DEFAULT_SERVER and
        // QUEQIAO_DEFAULT_PIN when the APK is built; empty otherwise: typed in the login form).
        buildConfigField("String", "DEFAULT_SERVER", "\"${System.getenv("QUEQIAO_DEFAULT_SERVER") ?: ""}\"")
        buildConfigField("String", "DEFAULT_PIN", "\"${System.getenv("QUEQIAO_DEFAULT_PIN") ?: ""}\"")
        // Queqiao keyboard in this build: the Keyboards page offers it only then.
        buildConfigField("boolean", "KEYBOARD_SERVICE", "${!play}")
        // "Check for updates" from the update feed (Updates.kt): not in the Google Play build, which Google Play updates.
        buildConfigField("boolean", "SELF_UPDATE", "${!play}")
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        ndk {
            abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86_64")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // Signed with the debug key so it installs as it is (no store), or unsigned for the release keystore.
            signingConfig = if (unsigned) null else signingConfigs.getByName("debug")
        }
    }

    // The service's accessibility configuration (res/xml/keyboard_service.xml), in every build but the Google Play one.
    if (!play) sourceSets.getByName("main").res.srcDir("src/keyboard/res")

    lint {
        // Lint's ForegroundServiceType check reads one manifest of a build, which in the Google Play build is the
        // overlay (src/play/AndroidManifest.xml, without FileTransferService): a false error there only. The usual
        // build's lint checks the same code against the main manifest.
        if (play) disable += "ForegroundServiceType"
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }
    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }
}

// The Google Play build lays src/play/AndroidManifest.xml over the main manifest, for every build type: it takes the
// service out, and the permission to install apps with the updates' receiver (tools:node="remove").
androidComponents {
    onVariants { variant ->
        if (play) variant.sources.manifests.addStaticManifestFile("src/play/AndroidManifest.xml")
    }
}

dependencies {
    val compose = platform("androidx.compose:compose-bom:2024.12.01")
    implementation(compose)
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.compose.material3:material3")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation(compose)
    androidTestImplementation("androidx.test.ext:junit:1.2.1")
    androidTestImplementation("androidx.test:runner:1.6.2")
    androidTestImplementation("androidx.compose.ui:ui-test-junit4")
    debugImplementation("androidx.compose.ui:ui-test-manifest")
}
