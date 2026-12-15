// GENERATED CODE - DO NOT MODIFY BY HAND
// coverage:ignore-file
// ignore_for_file: type=lint, type=warning, deprecated_member_use, deprecated_member_use_from_same_package
// ignore_for_file: unused_element, deprecated_member_use, deprecated_member_use_from_same_package, use_function_type_syntax_for_parameters, unnecessary_const, avoid_init_to_null, invalid_override_different_default_values_named, prefer_expression_function_bodies, annotate_overrides, invalid_annotation_target, unnecessary_question_mark

part of 'recorder.dart';

// **************************************************************************
// FreezedGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// dart format off
T _$identity<T>(T value) => value;

/// @nodoc
mixin _$CaptureEvent {
  String get reason;

  @override
  bool operator ==(Object other) {
    final _this = this as CaptureEvent;
    return identical(this, other) ||
        (other.runtimeType == runtimeType &&
            other is CaptureEvent &&
            (identical(other.reason, _this.reason) ||
                other.reason == _this.reason));
  }

  @override
  int get hashCode {
    final _this = this as CaptureEvent;
    return Object.hash(runtimeType, _this.reason);
  }

  @override
  String toString() {
    final _this = this as CaptureEvent;
    return 'CaptureEvent(reason: ${_this.reason})';
  }
}

/// Adds pattern-matching-related methods to [CaptureEvent].
extension CaptureEventPatterns on CaptureEvent {
  /// A variant of `map` that fallback to returning `orElse`.
  ///
  /// It is equivalent to doing:
  /// ```dart
  /// switch (sealedClass) {
  ///   case final Subclass value:
  ///     return ...;
  ///   case _:
  ///     return orElse();
  /// }
  /// ```

  @optionalTypeArgs
  TResult maybeMap<TResult extends Object?>({
    TResult Function(CaptureEvent_Ended value)? ended,
    required TResult orElse(),
  }) {
    final _that = this;
    switch (_that) {
      case CaptureEvent_Ended() when ended != null:
        return ended(_that);
      case _:
        return orElse();
    }
  }

  /// A `switch`-like method, using callbacks.
  ///
  /// Callbacks receives the raw object, upcasted.
  /// It is equivalent to doing:
  /// ```dart
  /// switch (sealedClass) {
  ///   case final Subclass value:
  ///     return ...;
  ///   case final Subclass2 value:
  ///     return ...;
  /// }
  /// ```

  @optionalTypeArgs
  TResult map<TResult extends Object?>({
    required TResult Function(CaptureEvent_Ended value) ended,
  }) {
    final _that = this;
    switch (_that) {
      case CaptureEvent_Ended():
        return ended(_that);
    }
  }

  /// A variant of `map` that fallback to returning `null`.
  ///
  /// It is equivalent to doing:
  /// ```dart
  /// switch (sealedClass) {
  ///   case final Subclass value:
  ///     return ...;
  ///   case _:
  ///     return null;
  /// }
  /// ```

  @optionalTypeArgs
  TResult? mapOrNull<TResult extends Object?>({
    TResult? Function(CaptureEvent_Ended value)? ended,
  }) {
    final _that = this;
    switch (_that) {
      case CaptureEvent_Ended() when ended != null:
        return ended(_that);
      case _:
        return null;
    }
  }

  /// A variant of `when` that fallback to an `orElse` callback.
  ///
  /// It is equivalent to doing:
  /// ```dart
  /// switch (sealedClass) {
  ///   case Subclass(:final field):
  ///     return ...;
  ///   case _:
  ///     return orElse();
  /// }
  /// ```

  @optionalTypeArgs
  TResult maybeWhen<TResult extends Object?>({
    TResult Function(String reason)? ended,
    required TResult orElse(),
  }) {
    final _that = this;
    switch (_that) {
      case CaptureEvent_Ended() when ended != null:
        return ended(_that.reason);
      case _:
        return orElse();
    }
  }

  /// A `switch`-like method, using callbacks.
  ///
  /// As opposed to `map`, this offers destructuring.
  /// It is equivalent to doing:
  /// ```dart
  /// switch (sealedClass) {
  ///   case Subclass(:final field):
  ///     return ...;
  ///   case Subclass2(:final field2):
  ///     return ...;
  /// }
  /// ```

  @optionalTypeArgs
  TResult when<TResult extends Object?>({
    required TResult Function(String reason) ended,
  }) {
    final _that = this;
    switch (_that) {
      case CaptureEvent_Ended():
        return ended(_that.reason);
    }
  }

  /// A variant of `when` that fallback to returning `null`
  ///
  /// It is equivalent to doing:
  /// ```dart
  /// switch (sealedClass) {
  ///   case Subclass(:final field):
  ///     return ...;
  ///   case _:
  ///     return null;
  /// }
  /// ```

  @optionalTypeArgs
  TResult? whenOrNull<TResult extends Object?>({
    TResult? Function(String reason)? ended,
  }) {
    final _that = this;
    switch (_that) {
      case CaptureEvent_Ended() when ended != null:
        return ended(_that.reason);
      case _:
        return null;
    }
  }
}

/// @nodoc

class CaptureEvent_Ended extends CaptureEvent {
  const CaptureEvent_Ended({required this.reason}) : super._();

  @override
  final String reason;

  @override
  bool operator ==(Object other) {
    return identical(this, other) ||
        (other.runtimeType == runtimeType &&
            other is CaptureEvent_Ended &&
            (identical(other.reason, reason) || other.reason == reason));
  }

  @override
  int get hashCode {
    return Object.hash(runtimeType, reason);
  }

  @override
  String toString() {
    return 'CaptureEvent.ended(reason: $reason)';
  }
}

// dart format on
