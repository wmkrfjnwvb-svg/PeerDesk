plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
}

// 界面截图（Paparazzi，JVM 上渲染 Compose 成 PNG，不要模拟器）：只在加 -Pscreenshots 时启用，
// 平时的 testDebugUnitTest 不受影响（不装插件、截图测试的源码也不编译）。用法见 android/screenshots.sh。
val screenshots = project.hasProperty("screenshots")
if (screenshots) apply(plugin = "app.cash.paparazzi")

android {
    namespace = "ai.peerdesk.app"
    compileSdk = 36

    defaultConfig {
        applicationId = "ai.peerdesk.app"
        minSdk = 29
        targetSdk = 36
        // CI 传入 PEERDESK_VERSION_CODE（运行序号）：同一个签名下，新包的 versionCode 必须更大才能覆盖安装
        versionCode = System.getenv("PEERDESK_VERSION_CODE")?.toIntOrNull() ?: 1
        versionName = "0.1.0" + (System.getenv("PEERDESK_COMMIT")?.takeIf { it.isNotBlank() }?.let { " ($it)" } ?: "")
        // 只打 arm64：Rust 核心只编了 aarch64-linux-android
        ndk { abiFilters += "arm64-v8a" }
    }

    // 发布签名：固定的一把密钥（CI 里来自 GitHub Actions 的 secrets），所以新包能覆盖安装旧包。
    // 没设 PEERDESK_KEYSTORE 时不签名（本地构建照旧可用）。别名固定 peerdesk，库密码和密钥密码相同。
    val keystorePath = System.getenv("PEERDESK_KEYSTORE")?.takeIf { it.isNotBlank() }
    if (keystorePath != null) {
        signingConfigs {
            create("release") {
                storeFile = file(keystorePath)
                storePassword = System.getenv("PEERDESK_KEYSTORE_PASSWORD")
                keyAlias = "peerdesk"
                keyPassword = System.getenv("PEERDESK_KEYSTORE_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            if (keystorePath != null) signingConfig = signingConfigs.getByName("release")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures { compose = true }

    // 本地库不压缩、按页对齐，系统直接从 APK 里映射（Android 6+ 的常规做法）
    packaging { jniLibs { useLegacyPackaging = false } }

    testOptions {
        unitTests.isReturnDefaultValues = true
        unitTests.isIncludeAndroidResources = true
    }
}

if (screenshots) {
    android.sourceSets.getByName("test").java.srcDir("src/screenshots/java")
}

kotlin {
    compilerOptions { jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17) }
}

dependencies {
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.foundation)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.compose.material.icons)

    testImplementation(libs.junit)
    testImplementation(platform(libs.androidx.compose.bom))
    testImplementation("androidx.compose.ui:ui-test-junit4")
    testImplementation("org.robolectric:robolectric:4.16.1")
    debugImplementation("androidx.compose.ui:ui-test-manifest")
    // android.jar 里的 org.json 在 JVM 测试里是空桩；用 Apache-2.0 的真实现（只进测试）
    testImplementation("com.vaadin.external.google:android-json:0.0.20131108.vaadin1")
}
