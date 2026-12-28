import org.jetbrains.kotlin.gradle.dsl.JvmTarget

// The Kotlin sources and tests of the Android library, which use nothing of Android, with libraries for computers.
plugins {
    kotlin("jvm")
    kotlin("plugin.serialization")
    `maven-publish`
}
group = "de.mindoo"
version = "0.0.7"
val shared = rootProject.file("../android/mindoodb/src")
java {
    withSourcesJar()
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
}
kotlin { compilerOptions { jvmTarget = JvmTarget.JVM_17; freeCompilerArgs.add("-Xjdk-release=17") } }
sourceSets {
    main { kotlin.srcDir(shared.resolve("main/java")) }
    test { kotlin.srcDir(shared.resolve("test/java")) }
}
dependencies {
    api("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.10.2")
    api("org.jetbrains.kotlinx:kotlinx-serialization-json:1.9.0")
    implementation("net.java.dev.jna:jna:5.18.1")
    testImplementation("junit:junit:4.13.2")
}
// The libraries are in the jar, not in that with the sources.
tasks.named<Jar>("sourcesJar") { exclude("*/*mindoodb_ffi.*") }
publishing {
    // `./gradlew :mindoodb:publish` writes a Maven repository into build/maven-jvm.
    repositories { maven(rootProject.file("../../build/maven-jvm")) }
    publications { register<MavenPublication>("release") {
        artifactId = "mindoodb-jvm"
        from(components["java"])
        pom { licenses { license { name = "Apache-2.0"; url = "https://www.apache.org/licenses/LICENSE-2.0.txt" } } }
    } }
}
