import org.gradle.api.tasks.Exec

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val clientsDir = rootProject.layout.projectDirectory.dir("..").asFile
val jniLibsDir = layout.buildDirectory.dir("rustJniLibs")
val prebuiltJniDir = System.getenv("EXE_PREBUILT_JNI_DIR")

val cargoNdkBuild = tasks.register<Exec>("cargoNdkBuild") {
    onlyIf { prebuiltJniDir.isNullOrBlank() }
    workingDir = clientsDir
    commandLine(
        "cargo", "ndk",
        "-t", "arm64-v8a",
        "-o", jniLibsDir.get().asFile.absolutePath,
        "build", "-p", "exe-mobile", "--release",
    )
    inputs.dir(File(clientsDir, "crates/exe-core/src"))
    inputs.dir(File(clientsDir, "crates/exe-cli/src"))
    inputs.dir(File(clientsDir, "crates/exe-mobile/src"))
    inputs.file(File(clientsDir, "Cargo.toml"))
    inputs.file(File(clientsDir, "Cargo.lock"))
    outputs.dir(jniLibsDir)
}

android {
    namespace = "io.ntnl.exe"
    compileSdk = 35

    defaultConfig {
        applicationId = "io.ntnl.exe"
        minSdk = 26
        targetSdk = 35
        versionCode = 130
        versionName = "0.13.0"
        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    signingConfigs {
        val keystorePath = System.getenv("EXE_ANDROID_KEYSTORE")
        if (!keystorePath.isNullOrBlank()) {
            create("release") {
                storeFile = file(keystorePath)
                storePassword = System.getenv("EXE_ANDROID_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("EXE_ANDROID_KEY_ALIAS")
                keyPassword = System.getenv("EXE_ANDROID_KEY_PASSWORD")
                storeType = "PKCS12"
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.findByName("release")
                ?: signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    buildFeatures {
        buildConfig = true
    }

    if (!prebuiltJniDir.isNullOrBlank()) {
        sourceSets["main"].jniLibs.srcDir(file(prebuiltJniDir))
    } else {
        sourceSets["main"].jniLibs.srcDir(jniLibsDir)
    }

    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }
}

tasks.named("preBuild") {
    dependsOn(cargoNdkBuild)
}

dependencies {
    implementation("androidx.core:core:1.15.0")
}
