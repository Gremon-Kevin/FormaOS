@echo off
rem 相对本 .cmd 自身定位，仓库搬到别处也不用改。
node "%~dp0rustc-wrapper.js" %*
