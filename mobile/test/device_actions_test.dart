import 'package:flutter_test/flutter_test.dart';
import 'package:zeroide_mobile/src/bridge.dart';
import 'package:zeroide_mobile/src/device_actions.dart';

void main() {
  test('an international number needs an explicit country or a usable phone region', () {
    expect(internationalNumber('2025550101', 'US'), '+12025550101');
    expect(internationalNumber('+12025550101', null), '+12025550101');
    expect(internationalNumber('2025550101', null), isNull);
    expect(internationalNumber('1', 'US'), isNull);
    expect(internationalNumber('1234', 'XX'), isNull);
  });

  test('only a dialable number survives formatting, not URLs or post-dial codes', () {
    expect(dialNumber('+1 (202) 555-0101'), '+12025550101');
    for (final value in [null, '', '  ', 'tel:123', '*12#', '123;456', '1,2', '1+2', '1' * 16]) {
      expect(dialNumber(value), isNull);
    }
  });

  test('the page cannot pick a number in place of the person', () async {
    final device = DeviceActions();
    const entered = {'number': '+1 (202) 555-0101'};
    final normalized = await device.run(DeviceAction.international, entered);
    expect(normalized.value, '+12025550101');
    final reply = await device.run(DeviceAction.dial, {'number': normalized.value});
    expect(reply.status, 409);
    expect((await device.run(DeviceAction.international, {'number': '*12#'})).status, 503);
    await device.dispose();
    expect((await device.run(DeviceAction.listen, {})).status, 503);
  });
}
