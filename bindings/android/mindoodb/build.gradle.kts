plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.serialization")
    id("maven-publish")
}
group = "de.mindoo"
version = "0.0.6"
android {
    namespace = "de.mindoo.mindoodb"
    compileSdk = 36
    defaultConfig {
        minSdk = 26
        consumerProguardFiles("consumer-rules.pro")
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }
    // The same tests on a phone: ./gradlew :mindoodb:connectedDebugAndroidTest
    sourceSets["androidTest"].java.srcDir("src/test/java")
    publishing { singleVariant("release") { withSourcesJar() } }
    testOptions.unitTests.all {
        // The tests run on this computer, with its own build of the library.
        it.systemProperty("jna.library.path", rootProject.file("../../target/release").path)
    }
}
kotlin { jvmToolchain(21) }
dependencies {
    api("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.10.2")
    api("org.jetbrains.kotlinx:kotlinx-serialization-json:1.9.0")
    implementation("net.java.dev.jna:jna:5.18.1@aar")
    testImplementation("net.java.dev.jna:jna:5.18.1")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test:runner:1.7.0")
}
publishing {
    // `./gradlew :mindoodb:publish` writes a Maven repository into build/maven.
    repositories { maven(rootProject.file("../../build/maven")) }
    publications { register<MavenPublication>("release") { 
        artifactId = "mindoodb"
        pom { licenses { license { name = "Apache-2.0"; url = "https://www.apache.org/licenses/LICENSE-2.0.txt" } } }
        afterEvaluate { from(components["release"]) }
    } }
}
