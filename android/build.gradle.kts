buildscript {
    dependencies {
        classpath("com.android.tools.build:gradle:9.5.3")
        classpath("org.jetbrains.kotlin:kotlin-gradle-plugin:2.5.0")
    }
}

plugins {
    id("com.android.application") version "9.5.3"
    id("org.jetbrains.kotlin.plugin.compose") version "2.5.0"
}

// Raise it whenever phones should get a new app: computers offer it to them.
// The test makes a second, newer one with -Pnewer.
val appVersion = 6 + if (hasProperty("newer")) 1 else 0

// an empty file whose name tells the computer how new the app is
val about = layout.buildDirectory.dir("about").get().asFile
about.deleteRecursively()
about.mkdirs()
File(about, "version-$appVersion").createNewFile()

android {
    namespace = "io.github.toren_linux.connect"
    compileSdk = 37
    defaultConfig {
        applicationId = "io.github.toren_linux.connect"
        minSdk = 29
        targetSdk = 36
        versionCode = appVersion
        versionName = "0.6.0"
    }
    buildFeatures.compose = true
    sourceSets["main"].assets.directories += about.path
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    signingConfigs {
        // one key for all test builds, so a new one installs over the old one
        getByName("debug") {
            storeFile = file("test.keystore")
            storePassword = "android"
            keyAlias = "test"
            keyPassword = "android"
        }
    }
    buildTypes {
        debug {
            applicationIdSuffix = ".test"
            versionNameSuffix = "-test"
            signingConfig = signingConfigs.getByName("debug")
        }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }
    lint {
        abortOnError = true
        checkReleaseBuilds = false
        // English only for now
        disable += listOf("SetTextI18n", "GradleDependency", "NewerVersionAvailable", "AndroidGradlePluginVersion", "OldTargetApi")
    }
}

dependencies {
    implementation("androidx.activity:activity-compose:1.13.0")
    implementation("androidx.compose.material3:material3:1.4.0")
    implementation("androidx.core:core-ktx:1.19.1")
}
