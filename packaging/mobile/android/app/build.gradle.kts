import groovy.json.JsonSlurper
import java.util.Properties

plugins {
    id("com.android.application")
}

// The Cargo workspace this project packages, and the package in it to build.
val workspace = rootDir.resolve("../../..")
val rustPackage = "rclash-app-cpui"
val abis = providers.gradleProperty("cpui.abis").get().split(',').map(String::trim)
val minimumSdk = 26

// CPUI's activity and input view come as Java source in the cpui crate, wherever Cargo keeps it.
val cpuiJava = providers.exec {
    workingDir = workspace
    commandLine("cargo", "metadata", "--format-version", "1")
}.standardOutput.asText.get().let { metadata ->
    @Suppress("UNCHECKED_CAST")
    val packages = (JsonSlurper().parseText(metadata) as Map<String, Any>)["packages"] as List<Map<String, Any>>
    val manifest = packages.first { it["name"] == "cpui" }["manifest_path"] as String
    File(manifest).resolveSibling("android/java")
}

val rustLibraries = layout.buildDirectory.dir("rust").get().asFile

// Release signing reads `keystore.properties` beside this project when it exists:
// storeFile, storePassword, keyAlias and keyPassword. Never commit that file.
val keystore = rootDir.resolve("keystore.properties").takeIf(File::exists)?.let { file ->
    Properties().apply { file.inputStream().use { load(it) } }
}

android {
    namespace = "io.rclash.cpui"
    compileSdk = 36
    ndkVersion = "28.2.13676358"

    defaultConfig {
        applicationId = "io.rclash.cpui"
        minSdk = minimumSdk
        targetSdk = 36
        versionCode = 11
        versionName = "0.2.8-beta.13"
        ndk {
            abiFilters += abis
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_11
        targetCompatibility = JavaVersion.VERSION_11
    }

    sourceSets {
        getByName("main") {
            java.directories.add(cpuiJava.absolutePath)
            jniLibs.directories.add(rustLibraries.absolutePath)
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = true
        }
    }

    signingConfigs {
        keystore?.let { properties ->
            create("release") {
                storeFile = rootDir.resolve(properties.getProperty("storeFile"))
                storePassword = properties.getProperty("storePassword")
                keyAlias = properties.getProperty("keyAlias")
                keyPassword = properties.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            // Nothing to shrink: the app is one native library and CPUI's three classes.
            isMinifyEnabled = false
            signingConfig = signingConfigs.findByName("release")
        }
    }
}

// Builds the Rust library for each ABI with cargo-ndk, which points Cargo at the NDK's linker,
// into the directory the packaging reads native libraries from.
val cargoBuild = tasks.register<Exec>("cargoBuild") {
    workingDir = workspace
    environment("ANDROID_NDK_HOME", androidComponents.sdkComponents.ndkDirectory.get().asFile.path)
    commandLine(
        listOf("cargo", "ndk") +
            abis.flatMap { listOf("--target", it) } +
            listOf("--platform", minimumSdk.toString(), "--output-dir", rustLibraries.path) +
            listOf("build", "--lib", "--release", "--package", rustPackage),
    )
    // Cargo decides what is out of date.
    outputs.upToDateWhen { false }
}

val prebuiltRust = providers.gradleProperty("cpui.prebuiltRust").orNull == "true"

if (!prebuiltRust) {
    tasks.named("preBuild") {
        dependsOn(cargoBuild)
    }
}
