import { Data, NtExecutable, NtExecutableResource, Resource } from 'resedit';

// ProductName is also used by Electron's Windows toast shortcut registration.
// A Rust program has no resources yet, and gets its icon as number 1.
export function brandWindowsExecutable(contents, icon, version, filename = 'Patterm.exe') {
  const executable = NtExecutable.from(contents);
  const resources = NtExecutableResource.from(executable);
  const versions = Resource.VersionInfo.fromEntries(resources.entries);
  if (!versions.length) versions.push(Resource.VersionInfo.create(1033, {}, [{ lang: 1033, codepage: 1200, values: {} }]));
  if (versions.length !== 1) throw new Error('Expected one Windows executable version resource');
  const info = versions[0];
  const numeric = version.split('-')[0];
  info.setFileVersion(numeric);
  info.setProductVersion(numeric);
  for (const language of info.getAllLanguagesForStringValues()) {
    info.setStringValues(language, {
      ProductName: 'Patterm', FileDescription: 'Patterm', InternalName: 'Patterm',
      OriginalFilename: filename, FileVersion: version, ProductVersion: version
    });
  }
  info.outputToResourceEntries(resources.entries);
  const groups = Resource.IconGroupEntry.fromEntries(resources.entries);
  if (groups.length > 1) throw new Error('Expected one Windows executable icon group');
  Resource.IconGroupEntry.replaceIconsForResource(resources.entries, groups[0]?.id ?? 1, groups[0]?.lang ?? 1033,
    Data.IconFile.from(icon).icons.map((entry) => entry.data));
  resources.outputResource(executable);
  return Buffer.from(executable.generate());
}
