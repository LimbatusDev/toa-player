%global debug_package %{nil}

Name:           toa
Version:        %{toa_version}
Release:        1
Summary:        Toa desktop music player
License:        GPL-3.0-only
URL:            https://github.com/LimbatusDev/toa-player

# Winit loads these at runtime, so RPM cannot infer them from the binary.
%if %{__isa_bits} == 64
%global so_suffix ()(64bit)
%endif
Requires:       libxkbcommon.so.0%{?so_suffix}, libxkbcommon-x11.so.0%{?so_suffix}
Requires:       libX11.so.6%{?so_suffix}, libX11-xcb.so.1%{?so_suffix}
Requires:       libXcursor.so.1%{?so_suffix}, libXi.so.6%{?so_suffix}
Requires:       libXrandr.so.2%{?so_suffix}, libwayland-client.so.0%{?so_suffix}

%description
Play local MP3, FLAC, WAV, M4A, Ogg Vorbis and Ogg Opus files.

%install
mkdir -p "%{buildroot}"
cp -a "%{_topdir}/root/usr" "%{buildroot}/"

%files
%license %{_datadir}/licenses/toa/LICENSE
%license %{_datadir}/licenses/toa/THIRD-PARTY-NOTICES
%{_bindir}/toa
%{_datadir}/applications/toa.desktop
%{_datadir}/icons/hicolor/scalable/apps/toa.svg
