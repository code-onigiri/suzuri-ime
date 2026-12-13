cmake_minimum_required(VERSION 3.16)
project(fcitx5-suzuri VERSION 1.0.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

include(GNUInstallDirs)

find_package(Fcitx5Core REQUIRED)

add_library(fcitx5-suzuri MODULE
    src/suzuri_client.cpp
    src/suzuri_engine.cpp
)

set_target_properties(fcitx5-suzuri PROPERTIES
    PREFIX ""
    CXX_VISIBILITY_PRESET hidden
    VISIBILITY_INLINES_HIDDEN ON
)

target_link_libraries(fcitx5-suzuri PRIVATE Fcitx5::Core)

install(TARGETS fcitx5-suzuri
    DESTINATION "${CMAKE_INSTALL_LIBDIR}/fcitx5"
)

configure_file(
    "${CMAKE_CURRENT_SOURCE_DIR}/data/suzuri.conf.in"
    "${CMAKE_CURRENT_BINARY_DIR}/suzuri.conf"
    @ONLY
)
configure_file(
    "${CMAKE_CURRENT_SOURCE_DIR}/data/suzuri-im.conf.in"
    "${CMAKE_CURRENT_BINARY_DIR}/suzuri-im.conf"
    @ONLY
)

install(FILES "${CMAKE_CURRENT_BINARY_DIR}/suzuri.conf"
    DESTINATION "${CMAKE_INSTALL_DATADIR}/fcitx5/addon"
)
install(FILES "${CMAKE_CURRENT_BINARY_DIR}/suzuri-im.conf"
    DESTINATION "${CMAKE_INSTALL_DATADIR}/fcitx5/inputmethod"
    RENAME "suzuri.conf"
)
