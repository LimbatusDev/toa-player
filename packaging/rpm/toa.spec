%global debug_package %{nil}

Name:           toa
Version:        %{toa_version}
Release:        1
Summary:        Toa desktop music player
License:        NOASSERTION
URL:            https://github.com/LimbatusDev/toa-player

%description
Play local MP3, FLAC, WAV, M4A and Ogg Vorbis files.

%install
mkdir -p "%{buildroot}"
cp -a "%{_topdir}/root/usr" "%{buildroot}/"

%files
%{_bindir}/toa
%{_datadir}/applications/toa.desktop
%{_datadir}/icons/hicolor/scalable/apps/toa.svg
