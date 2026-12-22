import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

// The release key lives outside the project and is never committed.
val signing = Properties().apply {
    val f = file(System.getenv("GLIDE_SIGNING") ?: "${System.getProperty("user.home")}/.local/share/glide-signing/keystore.properties")
    if (f.exists()) f.inputStream().use(::load)
}

android {
    namespace = "io.github.siddhantkashyap.glide"
    compileSdk = 36
    defaultConfig {
        applicationId = "io.github.siddhantkashyap.glide"
        minSdk = 31
        targetSdk = 36
        versionCode = 4
        versionName = "0.3.1"
        ndk { abiFilters += "arm64-v8a" }
    }
    signingConfigs {
        if (signing.isNotEmpty()) create("release") {
            storeFile = file(signing.getProperty("storeFile"))
            storePassword = signing.getProperty("storePassword")
            keyAlias = signing.getProperty("keyAlias")
            keyPassword = signing.getProperty("keyPassword")
        }
    }
    buildTypes {
        debug {
            applicationIdSuffix = ".debug"
            ndk { abiFilters += "x86_64" }   // the emulator
        }
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.findByName("release")
        }
    }
    // standard: what the QR code gives. full: adds screen control, see src/full.
    flavorDimensions += "reach"
    productFlavors {
        create("standard") { dimension = "reach"; isDefault = true }
        create("full") { dimension = "reach"; versionNameSuffix = "-full" }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    buildFeatures { compose = true }
    sourceSets["main"].java.srcDir(layout.buildDirectory.dir("rust/kotlin"))
    sourceSets["main"].jniLibs.srcDir(layout.buildDirectory.dir("rust/jniLibs"))
}

kotlin { compilerOptions { jvmTarget = JvmTarget.JVM_17 } }

// Glide's Rust core and its Kotlin bindings. Cargo itself skips work that is up to date.
val rustCore by tasks.registering(Exec::class) {
    val out = layout.buildDirectory.dir("rust").get().asFile
    commandLine("bash", rootProject.file("build-rust.sh"), out, "arm64-v8a", "x86_64")
}
tasks.named("preBuild") { dependsOn(rustCore) }

dependencies {
    implementation("net.java.dev.jna:jna:5.17.0@aar")   // used by the Rust bindings
    implementation("androidx.core:core-ktx:1.16.0")
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation(platform("androidx.compose:compose-bom:2025.06.01"))
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-core")
    testImplementation("junit:junit:4.13.2")
}
