cmake_minimum_required(VERSION 3.16)
project(suzuri-settings VERSION 1.2.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_AUTOMOC ON)

include(GNUInstallDirs)

find_package(Qt6 REQUIRED COMPONENTS Widgets Network)

add_executable(suzuri-settings
    src/main.cpp
)

target_link_libraries(suzuri-settings PRIVATE Qt6::Widgets Qt6::Network)

install(TARGETS suzuri-settings
    RUNTIME DESTINATION "${CMAKE_INSTALL_BINDIR}"
)

install(FILES data/suzuri-settings.desktop
    DESTINATION "${CMAKE_INSTALL_DATADIR}/applications"
)
